//! Server-side [`Repo`] implementation over SQLite.
//!
//! The queries themselves are `tt-sql`'s, the same code the browser runs on a
//! device's copy. This crate is what only the server does: opening the file,
//! migrating it, backing it up, cutting snapshots, and the tables that never
//! leave the Pi.
//!
//! # Why SQLite, and why one writer
//!
//! The server is a Raspberry Pi at a competition venue with no cloud tier
//! (REBUILD_SPEC.md 10). SQLite in WAL mode gives concurrent readers with a
//! single writer, which matches the actual load: ~50 devices reading constantly
//! and submitting a form every couple of minutes. The retired implementation ran
//! Postgres in a container next to the app for the same workload, which bought
//! nothing and cost a second process to keep alive on battery power.
//!
//! There is one connection, deliberately -- see [`SqliteRepo::connect`].
//!
//! # Why not an async driver
//!
//! SQLite is a library call into a local file: there is nothing to await. An
//! async driver (this was sqlx) wraps it in a worker thread and a channel, and
//! has no wasm32 build, which is why the browser needed a second copy of every
//! statement. Here a query runs on the calling thread, which
//! [`SqliteRepo::run`] first marks as blocking so the runtime moves its other
//! tasks elsewhere.

pub mod accounts;
pub mod admin;
#[cfg(test)]
mod assignments;
pub mod backup;
pub mod bundle;
pub mod migrate;
#[cfg(test)]
mod observations;
#[cfg(test)]
mod picklist;
pub mod refused;
pub mod replication;
pub mod schedule;
pub mod scratch;
pub mod snapshot;
#[cfg(test)]
mod standings;
pub mod storage;
pub mod token_key;
#[cfg(test)]
mod upstream;
#[cfg(test)]
mod weights;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use tokio::runtime::{Handle, RuntimeFlavor};
use tracing::warn;
use tt_core::assignments::{Assignment, Sighting};
use tt_core::picklist::Entry;
use tt_core::records::{Event, MatchRecord, Team, TeamEventStats};
use tt_core::review::{Decision, ReviewState};
use tt_core::season::WeightOverrides;
use tt_core::standings::Standing;
use tt_core::user::{Session, User};
use tt_repo::{
    Credentials, Device, Health, NewAssignment, NewObservation, NewUser, Recorded, Repo, RepoError,
    Result, Scout, StoredObservation,
};
use tt_sql::Store;
use tt_sql::sql::query_err;

pub use rusqlite;

/// Time to wait for another process's lock before giving up.
///
/// Short on purpose: on a single-writer database a long queue means something is
/// already wrong, and a scout staring at a spinner is worse than an error they
/// can retry.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Where a database URL points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// `sqlite::memory:`. Nothing is kept once the connection closes.
    Memory,
    /// `sqlite://path`, relative or absolute.
    File(PathBuf),
}

impl Target {
    /// Read a `sqlite:` URL: `sqlite::memory:`, `sqlite://relative/path`,
    /// `sqlite:///absolute/path`, or `sqlite:path`. A `?mode=...` on the end
    /// is accepted and ignored: the file is always opened read-write and
    /// made if missing. Paths are taken as written, with no `%` decoding.
    pub fn parse(url: &str) -> Result<Target> {
        let bad = || RepoError::Unavailable(format!("bad database url {url:?}"));
        let rest = url.strip_prefix("sqlite:").ok_or_else(bad)?;
        let rest = rest.strip_prefix("//").unwrap_or(rest);
        let path = rest.split_once('?').map_or(rest, |(path, _)| path);
        match path {
            "" => Err(bad()),
            ":memory:" => Ok(Target::Memory),
            path => Ok(Target::File(PathBuf::from(path))),
        }
    }
}

struct Inner {
    target: Target,
    /// `None` until first used, and again after [`SqliteRepo::close`].
    store: Mutex<Option<Store>>,
}

#[derive(Clone)]
pub struct SqliteRepo {
    inner: Arc<Inner>,
}

impl SqliteRepo {
    /// Open (creating if absent) the database at `url` without touching it.
    ///
    /// Connection is **lazy**: this returns successfully even if the file is
    /// unreadable or the disk is missing. That is required behaviour, not
    /// laziness on our part -- the server must boot and serve degraded pages when
    /// storage is unavailable (REBUILD_SPEC.md 8, F5). Call [`SqliteRepo::health`]
    /// to find out whether it actually works. A file that could not be opened
    /// is tried again on the next call, so a disk that turns up late is used.
    ///
    /// One connection, shared by every clone. SQLite serialises writes anyway,
    /// and more connections just convert lock contention into confusing
    /// timeouts.
    pub fn connect(url: &str) -> Result<Self> {
        Ok(Self {
            inner: Arc::new(Inner {
                target: Target::parse(url)?,
                store: Mutex::new(None),
            }),
        })
    }

    /// Where this database lives.
    pub fn target(&self) -> &Target {
        &self.inner.target
    }

    fn open(&self) -> Result<Store> {
        let conn = match &self.inner.target {
            Target::Memory => Connection::open_in_memory(),
            Target::File(path) => open_file(path, true),
        }
        .map_err(|e| query_err("opening the database", e))?;
        // WAL: concurrent readers (a backup, tt-ops) alongside the single
        // writer. A memory database answers "memory", which is fine.
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
            // FULL: a commit is on the disk before the scout is told "saved".
            // Under NORMAL a power cut can roll back the last commits (Q3). It
            // costs an fsync per commit, which the SSD (P3) takes at about one
            // commit a minute without noticing (Q3b, LOAD_TEST.md).
            .and_then(|()| conn.execute_batch("PRAGMA synchronous = FULL"))
            // Enforce the FK constraints the schema declares. SQLite ignores
            // them unless asked -- an easy and expensive thing to forget.
            .and_then(|()| conn.execute_batch("PRAGMA foreign_keys = ON"))
            .map_err(|e| query_err("opening the database", e))?;
        Ok(Store::new(conn))
    }

    /// Run `work` on the one connection, and wait for it.
    ///
    /// Callers queue on a lock, so there is one statement, or one
    /// transaction, at a time. On tokio's multi-threaded runtime the thread
    /// is handed over as blocking for the duration, so other requests are not
    /// held up behind a slow disk. Do not call it from inside `work`: the
    /// lock is not re-entrant.
    pub fn run<T>(&self, work: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        let locked = || {
            let mut slot = self
                .inner
                .store
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if slot.is_none() {
                *slot = Some(self.open()?);
            }
            work(slot.as_ref().expect("opened just above"))
        };
        blocking(locked)
    }

    /// [`SqliteRepo::run`] for SQL written at the call site: a test's fixture,
    /// or a tool's one-off read.
    pub fn with<T>(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.run(|store| work(&store.conn).map_err(|e| query_err("query", e)))
    }

    /// Close the connection, which checkpoints the WAL into the file and
    /// removes the `-wal` and `-shm` beside it. The next call opens it again.
    pub fn close(&self) {
        let mut slot = self
            .inner
            .store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = None;
    }
}

/// Run `work`, which reads or writes a disk, on this thread. On tokio's
/// multi-threaded runtime the thread is first handed over as blocking, so the
/// requests queued on it move to another.
pub(crate) fn blocking<T>(work: impl FnOnce() -> T) -> T {
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(work),
        // A test's single-threaded runtime, or no runtime at all (tt-ops).
        _ => work(),
    }
}

/// A connection to a database file, with what every connection here wants.
pub(crate) fn open_file(path: &Path, create: bool) -> rusqlite::Result<Connection> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let conn = Connection::open_with_flags(path, flags)?;
    // Wait rather than immediately returning SQLITE_BUSY when another
    // process (a backup, tt-ops) holds the lock.
    conn.busy_timeout(BUSY_TIMEOUT)?;
    Ok(conn)
}

impl Repo for SqliteRepo {
    async fn health(&self) -> Health {
        match self.run(|s| Ok(s.health())) {
            Ok(health) => health,
            Err(e) => {
                warn!("database health probe failed: {e}");
                Health::Down
            }
        }
    }

    async fn schema_version(&self) -> Result<Option<i64>> {
        self.run(|s| s.schema_version())
    }

    // Each method runs `tt_sql::Store`'s of the same name on the connection.
    // The SQL is there, shared with the browser; this is only the index.

    async fn create_user(&self, new_user: NewUser, now: DateTime<Utc>) -> Result<User> {
        self.run(|s| s.create_user(new_user, now))
    }

    async fn credentials_by_email(&self, email: &str) -> Result<Option<Credentials>> {
        self.run(|s| s.credentials_by_email(email))
    }

    async fn user_by_id(&self, id: i64) -> Result<Option<User>> {
        self.run(|s| s.user_by_id(id))
    }

    async fn password_hash(&self, user_id: i64) -> Result<Option<String>> {
        self.run(|s| s.password_hash(user_id))
    }

    async fn set_password_hash(&self, user_id: i64, hash: &str, now: DateTime<Utc>) -> Result<()> {
        self.run(|s| s.set_password_hash(user_id, hash, now))
    }

    async fn record_login(&self, user_id: i64, now: DateTime<Utc>) -> Result<()> {
        self.run(|s| s.record_login(user_id, now))
    }

    async fn has_any_user(&self) -> Result<bool> {
        self.run(|s| s.has_any_user())
    }

    async fn create_session(&self, session: &Session, now: DateTime<Utc>) -> Result<()> {
        self.run(|s| s.create_session(session, now))
    }

    async fn session_user(
        &self,
        session_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<(Session, User)>> {
        self.run(|s| s.session_user(session_id, now))
    }

    async fn delete_session(&self, session_id: &str) -> Result<()> {
        self.run(|s| s.delete_session(session_id))
    }

    async fn purge_expired_sessions(&self, now: DateTime<Utc>) -> Result<u64> {
        self.run(|s| s.purge_expired_sessions(now))
    }

    async fn touch_device(
        &self,
        device_uuid: &str,
        user: Option<&User>,
        now: DateTime<Utc>,
    ) -> Result<Device> {
        self.run(|s| s.touch_device(device_uuid, user, now))
    }

    async fn device_by_uuid(&self, device_uuid: &str) -> Result<Option<Device>> {
        self.run(|s| s.device_by_uuid(device_uuid))
    }

    async fn record_clock_offset(
        &self,
        device_uuid: &str,
        offset_ms: i64,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.run(|s| s.record_clock_offset(device_uuid, offset_ms, now))
    }

    async fn list_devices(&self) -> Result<Vec<Device>> {
        self.run(|s| s.list_devices())
    }

    async fn rename_device(&self, id: i64, name: &str, now: DateTime<Utc>) -> Result<()> {
        self.run(|s| s.rename_device(id, name, now))
    }

    async fn list_scouts(&self) -> Result<Vec<Scout>> {
        self.run(|s| s.list_scouts())
    }

    async fn upsert_event(&self, event: &Event, now: DateTime<Utc>) -> Result<()> {
        self.run(|s| s.upsert_event(event, now))
    }

    async fn event(&self, key: &str) -> Result<Option<Event>> {
        self.run(|s| s.event(key))
    }

    async fn list_events(&self) -> Result<Vec<Event>> {
        self.run(|s| s.list_events())
    }

    async fn events_for_team(&self, team_number: i32) -> Result<Vec<Event>> {
        self.run(|s| s.events_for_team(team_number))
    }

    async fn active_events(
        &self,
        date: chrono::NaiveDate,
        lookahead_days: i64,
    ) -> Result<Vec<Event>> {
        self.run(|s| s.active_events(date, lookahead_days))
    }

    async fn upsert_team(&self, team: &Team, now: DateTime<Utc>) -> Result<()> {
        self.run(|s| s.upsert_team(team, now))
    }

    async fn team(&self, number: i32) -> Result<Option<Team>> {
        self.run(|s| s.team(number))
    }

    async fn event_teams(&self, event_key: &str) -> Result<Vec<Team>> {
        self.run(|s| s.event_teams(event_key))
    }

    async fn link_event_team(
        &self,
        event_key: &str,
        team_number: i32,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.run(|s| s.link_event_team(event_key, team_number, now))
    }

    async fn upsert_match(&self, record: &MatchRecord, now: DateTime<Utc>) -> Result<()> {
        self.run(|s| s.upsert_match(record, now))
    }

    async fn match_by_key(&self, key: &str) -> Result<Option<MatchRecord>> {
        self.run(|s| s.match_by_key(key))
    }

    async fn event_matches(&self, event_key: &str) -> Result<Vec<MatchRecord>> {
        self.run(|s| s.event_matches(event_key))
    }

    async fn team_matches(&self, event_key: &str, team_number: i32) -> Result<Vec<MatchRecord>> {
        self.run(|s| s.team_matches(event_key, team_number))
    }

    async fn event_assignments(&self, event_key: &str) -> Result<Vec<Assignment>> {
        self.run(|s| s.event_assignments(event_key))
    }

    async fn set_assignments(
        &self,
        assignments: &[NewAssignment],
        assigned_by: i64,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.run(|s| s.set_assignments(assignments, assigned_by, now))
    }

    async fn unassign(&self, match_key: &str, team_number: i32) -> Result<()> {
        self.run(|s| s.unassign(match_key, team_number))
    }

    async fn clear_assignments(&self, event_key: &str, match_key: Option<&str>) -> Result<u64> {
        self.run(|s| s.clear_assignments(event_key, match_key))
    }

    async fn upsert_team_stats(&self, stats: &TeamEventStats, now: DateTime<Utc>) -> Result<()> {
        self.run(|s| s.upsert_team_stats(stats, now))
    }

    async fn team_stats(
        &self,
        event_key: &str,
        team_number: i32,
    ) -> Result<Option<TeamEventStats>> {
        self.run(|s| s.team_stats(event_key, team_number))
    }

    async fn event_stats(&self, event_key: &str) -> Result<Vec<TeamEventStats>> {
        self.run(|s| s.event_stats(event_key))
    }

    async fn record_standings(
        &self,
        event_key: &str,
        standings: &[Standing],
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.run(|s| s.record_standings(event_key, standings, now))
    }

    async fn record_observation(
        &self,
        observation: &NewObservation,
        now: DateTime<Utc>,
    ) -> Result<Recorded> {
        self.run(|s| s.record_observation(observation, now))
    }

    async fn observed_teams(&self, match_key: &str, scouter_id: i64) -> Result<Vec<i32>> {
        self.run(|s| s.observed_teams(match_key, scouter_id))
    }

    async fn recorded_by(&self, event_key: &str, scouter_id: i64) -> Result<Vec<(String, i32)>> {
        self.run(|s| s.recorded_by(event_key, scouter_id))
    }

    async fn event_sightings(&self, event_key: &str) -> Result<Vec<Sighting>> {
        self.run(|s| s.event_sightings(event_key))
    }

    async fn pending_observations(&self, event_key: &str) -> Result<Vec<StoredObservation>> {
        self.run(|s| s.observations_in_state(event_key, ReviewState::Pending))
    }

    async fn approved_observations(&self, event_key: &str) -> Result<Vec<StoredObservation>> {
        self.run(|s| s.observations_in_state(event_key, ReviewState::Approved))
    }

    async fn weight_overrides(&self) -> Result<WeightOverrides> {
        self.run(|s| s.weight_overrides())
    }

    async fn replace_weight_overrides(
        &self,
        overrides: &WeightOverrides,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.run(|s| s.replace_weight_overrides(overrides, now))
    }

    async fn observation(&self, id: i64) -> Result<Option<StoredObservation>> {
        self.run(|s| s.observation(id))
    }

    async fn review_observation(
        &self,
        id: i64,
        decision: &Decision,
        reviewer_id: i64,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.run(|s| s.review_observation(id, decision, reviewer_id, now))
    }

    async fn reopen_observation(
        &self,
        id: i64,
        reopener_id: i64,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.run(|s| s.reopen_observation(id, reopener_id, now))
    }

    async fn declined_for(
        &self,
        event_key: &str,
        scouter_id: i64,
    ) -> Result<Vec<StoredObservation>> {
        self.run(|s| s.declined_for(event_key, scouter_id))
    }

    async fn pick_list(&self, owning_team: i32, event_key: &str) -> Result<Vec<Entry>> {
        self.run(|s| s.pick_list(owning_team, event_key))
    }

    async fn pick_list_doc(
        &self,
        owning_team: i32,
        event_key: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<u8>> {
        self.run(|s| s.pick_list_doc(owning_team, event_key, now))
    }

    async fn merge_pick_list(
        &self,
        owning_team: i32,
        event_key: &str,
        update: &[u8],
        now: DateTime<Utc>,
    ) -> Result<Vec<Entry>> {
        self.run(|s| s.merge_pick_list(owning_team, event_key, update, now))
    }

    async fn append_upstream(&self, entry: &tt_repo::NewUpstream) -> Result<Option<i64>> {
        self.run(|s| s.append_upstream(entry))
    }

    async fn upstream_since(&self, after: i64, limit: i64) -> Result<Vec<tt_repo::UpstreamEntry>> {
        self.run(|s| s.upstream_since(after, limit))
    }

    async fn latest_upstream(
        &self,
        api: &str,
        path: &str,
    ) -> Result<Option<tt_repo::UpstreamEntry>> {
        self.run(|s| s.latest_upstream(api, path))
    }

    async fn changes_since(
        &self,
        after: i64,
        limit: i64,
        settled_before: DateTime<Utc>,
    ) -> Result<Vec<tt_repo::Change>> {
        self.run(|s| s.changes_since(after, limit, settled_before))
    }

    async fn log_heads(&self) -> Result<(i64, i64)> {
        self.run(|s| s.log_heads())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_read_as_they_always_have() {
        let file = |path: &str| Some(Target::File(path.into()));
        let parse = |url: &str| Target::parse(url).ok();
        assert_eq!(parse("sqlite::memory:"), Some(Target::Memory));
        assert_eq!(parse("sqlite://./tealteam.db"), file("./tealteam.db"));
        assert_eq!(
            parse("sqlite:///srv/tealteam/data/tealteam.db"),
            file("/srv/tealteam/data/tealteam.db")
        );
        assert_eq!(parse("sqlite://x.db?mode=rwc"), file("x.db"));
        assert_eq!(parse("sqlite:x.db"), file("x.db"));
        assert_eq!(parse("postgres://somewhere/db"), None);
        assert_eq!(parse("sqlite://"), None);
    }

    #[tokio::test]
    async fn in_memory_database_is_healthy() {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        assert_eq!(repo.health().await, Health::Ready);
    }

    #[tokio::test]
    async fn fresh_database_has_no_schema_version() {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        assert_eq!(repo.schema_version().await.expect("probe"), None);
    }

    #[tokio::test]
    async fn schema_version_reads_back_what_was_set() {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        // PRAGMA does not accept bind parameters.
        repo.with(|c| c.execute_batch("PRAGMA user_version = 7"))
            .expect("set version");

        assert_eq!(repo.schema_version().await.expect("probe"), Some(7));
    }

    #[tokio::test]
    async fn unreachable_database_reports_down_rather_than_erroring() {
        // A directory that does not exist: connect() succeeds because it is lazy,
        // and the failure surfaces as Health::Down. This is the behaviour startup
        // depends on to degrade instead of aborting.
        let repo =
            SqliteRepo::connect("sqlite:///nonexistent-dir/tealteam.db").expect("lazy connect");
        assert_eq!(repo.health().await, Health::Down);
        let err = repo.has_any_user().await.unwrap_err();
        assert!(matches!(err, RepoError::Unavailable(_)), "{err}");
    }

    #[tokio::test]
    async fn a_database_that_turns_up_late_is_used() {
        // The SSD was not mounted at boot; someone plugs it in.
        let db = TempDb::new("late");
        let folder = db.0.join("mounted-later");
        let repo = SqliteRepo::connect(&format!("sqlite://{}", folder.join("t.db").display()))
            .expect("lazy connect");
        assert_eq!(repo.health().await, Health::Down);
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(repo.health().await, Health::Ready);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_runs_on_the_servers_runtime_too() {
        // The other tests use the single-threaded test runtime, where a
        // query simply runs. The server's is multi-threaded, where the
        // thread is handed over first.
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        migrate::apply(&repo).await.expect("migrate");
        let asked = (0..8).map(|_| {
            let repo = repo.clone();
            tokio::spawn(async move { repo.has_any_user().await })
        });
        for answer in asked {
            assert!(!answer.await.unwrap().unwrap());
        }
    }

    #[tokio::test]
    async fn foreign_keys_are_enforced() {
        // SQLite ignores FK constraints unless explicitly enabled; verify we did.
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        let enabled: i64 = repo
            .with(|c| c.query_row("PRAGMA foreign_keys", [], |row| row.get(0)))
            .expect("read pragma");
        assert_eq!(enabled, 1);
    }

    /// A database file in a directory of its own, removed on drop.
    struct TempDb(std::path::PathBuf);

    impl TempDb {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tt-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDb(dir)
        }
        fn url(&self) -> String {
            format!("sqlite://{}", self.0.join("tealteam.db").display())
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn a_file_database_is_wal_with_full_sync() {
        // P3. Memory databases cannot be WAL, so this needs a real file. FULL,
        // not NORMAL, so a power cut cannot undo a confirmed save (Q3b).
        let db = TempDb::new("wal");
        let repo = SqliteRepo::connect(&db.url()).expect("connect");
        let mode: String = repo
            .with(|c| c.query_row("PRAGMA journal_mode", [], |row| row.get(0)))
            .unwrap();
        assert_eq!(mode, "wal");
        let sync: i64 = repo
            .with(|c| c.query_row("PRAGMA synchronous", [], |row| row.get(0)))
            .unwrap();
        assert_eq!(sync, 2, "FULL");
    }

    #[test]
    fn there_is_one_writer_and_the_next_one_waits() {
        // P3. The one connection is the single writer: while a transaction is
        // open, nothing else in the process can write, and a second write
        // waits for it rather than failing with SQLITE_BUSY.
        let db = TempDb::new("writer");
        let repo = SqliteRepo::connect(&db.url()).expect("connect");
        repo.with(|c| c.execute_batch("CREATE TABLE t (n INTEGER)"))
            .unwrap();

        let (started, has_started) = std::sync::mpsc::channel();
        let first = {
            let repo = repo.clone();
            std::thread::spawn(move || {
                repo.with(|c| {
                    let tx = c.unchecked_transaction()?;
                    tx.execute("INSERT INTO t VALUES (1)", [])?;
                    started.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                    tx.commit()
                })
            })
        };
        has_started.recv().unwrap();
        let asked = std::time::Instant::now();
        repo.with(|c| c.execute("INSERT INTO t VALUES (2)", []))
            .expect("then landed");
        assert!(
            asked.elapsed() >= Duration::from_millis(150),
            "the second write waited"
        );
        first.join().unwrap().unwrap();

        let rows: Vec<i64> = repo
            .with(|c| {
                c.prepare("SELECT n FROM t ORDER BY rowid")?
                    .query_map([], |row| row.get(0))?
                    .collect()
            })
            .unwrap();
        assert_eq!(rows, [1, 2]);
    }

    #[tokio::test]
    async fn a_backup_restores_into_a_fresh_database_with_everything_in_it() {
        // Q4: the deliberate restore test.
        let db = TempDb::new("backup");
        let repo = SqliteRepo::connect(&db.url()).expect("connect");
        migrate::apply(&repo).await.expect("migrate");
        let user = NewUser {
            email: "kim@example.com".into(),
            name: "Kim".into(),
            password_hash: "hash".into(),
            team_number: Some(10101),
            roles: tt_core::user::Roles::default(),
        };
        // No checkpoints: what follows stays in the -wal file, where a copy
        // of tealteam.db alone would miss it. The snapshot must not.
        repo.with(|c| c.query_row("PRAGMA wal_autocheckpoint = 0", [], |_| Ok(())))
            .unwrap();
        repo.create_user(user, Utc::now()).await.expect("user");
        let late = NewUser {
            email: "sam@example.com".into(),
            name: "Sam".into(),
            password_hash: "hash".into(),
            team_number: Some(10101),
            roles: tt_core::user::Roles::default(),
        };
        repo.create_user(late, Utc::now()).await.expect("late user");
        let main_file = std::fs::read(db.0.join("tealteam.db")).unwrap();
        assert!(
            !main_file.windows(15).any(|w| w == b"sam@example.com"),
            "Sam is only in the WAL"
        );

        // The server's writer is mid-transaction; the snapshot does not wait
        // for it, and does not see its uncommitted row.
        let dir = db.0.join("backups");
        std::fs::create_dir(&dir).unwrap();
        let url = db.url();
        let taken = repo
            .with(|c| {
                let open_tx = c.unchecked_transaction()?;
                open_tx.execute(
                    "INSERT INTO events (tba_key, name, created_at, updated_at) \
                     VALUES ('x', 'x', '', '')",
                    [],
                )?;
                // Another thread, as the timed backup is another task.
                let taken = std::thread::scope(|scope| {
                    scope
                        .spawn(|| {
                            tokio::runtime::Builder::new_current_thread()
                                .build()
                                .unwrap()
                                .block_on(backup::snapshot(&url, &dir, Utc::now()))
                        })
                        .join()
                        .unwrap()
                });
                open_tx.rollback()?;
                Ok(taken)
            })
            .unwrap()
            .expect("snapshot");
        assert!(backup::taken_at(taken.file_name().unwrap().to_str().unwrap()).is_some());
        assert!(!std::fs::read_dir(&dir).unwrap().any(|e| {
            e.unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "partial")
        }));

        // The check: a fresh database from the file, at this build's schema.
        let restored = backup::check(&taken).await.expect("restores");
        assert_eq!(restored.migrated, 0, "taken by this build");
        assert_eq!(restored.counts[3], ("users", 2));
        assert_eq!(
            restored.counts[4],
            ("events", 0),
            "uncommitted is not in it"
        );

        // And put back the way PI_STORAGE.md says: copied into place, then
        // opened as the server opens it.
        let fresh = db.0.join("restored.db");
        std::fs::copy(&taken, &fresh).unwrap();
        let back = SqliteRepo::connect(&format!("sqlite://{}", fresh.display())).unwrap();
        migrate::apply(&back).await.unwrap();
        let sam = back
            .credentials_by_email("sam@example.com")
            .await
            .unwrap()
            .expect("the row that was only in the WAL came back");
        assert_eq!(sam.user.name, "Sam");
    }

    #[tokio::test]
    async fn a_file_that_is_not_a_database_fails_the_check() {
        let db = TempDb::new("notdb");
        let junk = db.0.join("tealteam-20260314T094000Z.db");
        std::fs::write(&junk, b"half a file").unwrap();
        let err = backup::check(&junk).await.unwrap_err();
        assert!(err.to_string().contains("not a database"), "{err}");
    }

    #[test]
    fn the_startup_log_can_say_where_the_database_is() {
        let db = TempDb::new("where");
        let at = storage::locate(&db.url()).expect("parses");
        assert_eq!(at.path.as_deref(), Some(db.0.join("tealteam.db").as_path()));
        // This machine's disk, whatever it is; on the Pi's SD card it would
        // say so.
        assert_ne!(at.medium, storage::Medium::Memory);
    }
}

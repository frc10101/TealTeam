//! The browser's [`LocalRepo`] (C4): the server's schema and the server's
//! queries (`tt-sql`), over SQLite compiled to wasm, kept in the origin
//! private file system.
//!
//! # What it opens
//!
//! A device's database is a snapshot (S10): the server's own file, cut down
//! to what this viewer may see, written to OPFS as `tealteam.sqlite3` by
//! `static/js/snapshot.js`. It is this build's schema, migrations table and
//! triggers included, so nothing here creates or migrates a table. Every trait
//! method runs `tt_sql::Store`'s, the code the server runs. The tests in
//! `tests/round_trip.rs` (C11) still run each method on both, from one
//! database: what differs between the two is how the file is opened (in
//! memory here, with foreign keys off), and every answer and every table
//! must match all the same.
//!
//! # Why the whole file is held in memory
//!
//! The database is read out of OPFS into memory with `sqlite3_deserialize`,
//! and every change is written back whole, swapped in by `createWritable`
//! only when complete. SQLite's OPFS file systems need a synchronous access
//! handle, which only a dedicated worker has, and the handler dispatch (C5)
//! runs in the service worker. A snapshot of a few events is a few
//! megabytes, and a write is a scout's form every couple of minutes.
//!
//! One context owns the file. A page and the service worker each opening it
//! would each write back their own copy, and the last one would win.
//!
//! # Foreign keys are off
//!
//! On the server they are on. Here they cannot be: a snapshot carries no
//! `devices` and only the `users` its rows name, by name (S10b), so a
//! scout's own observation can name a `scouter_id` this file has no row for. The server
//! enforces the keys when the row reaches it (C7); on the device they would
//! only refuse every offline write.
//!
//! Only in a secure context: https, or the device itself. Over the event
//! LAN's plain http there is no OPFS at all (open decision 9).

pub mod courier;
#[cfg(target_arch = "wasm32")]
pub mod opfs;
pub mod outbox;
pub mod pages;
pub mod sync;
pub mod viewer;
#[cfg(target_arch = "wasm32")]
mod worker;

use std::cell::Cell;
use std::future::Future;
use std::pin::Pin;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, MAIN_DB};
use tt_core::assignments::{Assignment, Sighting};
use tt_core::picklist::Entry;
use tt_core::records::{Event, MatchRecord, Team, TeamEventStats};
use tt_core::review::{Decision, ReviewState};
use tt_core::season::WeightOverrides;
use tt_core::standings::Standing;
use tt_core::user::{Session, User};
use tt_repo::{
    Change, Credentials, Device, Health, LocalRepo, NewAssignment, NewObservation, NewUpstream,
    NewUser, Recorded, RepoError, Result, Scout, StoredObservation, UpstreamEntry,
};

use tt_sql::Store;
use tt_sql::sql::Context;

/// The first sixteen bytes of every SQLite database file.
const MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// Writes the whole database somewhere it survives the page: OPFS in a
/// browser ([`opfs::open`]), anything at all in a test.
pub type Saver = Box<dyn Fn(Vec<u8>) -> Pin<Box<dyn Future<Output = Result<()>>>>>;

pub struct ClientRepo {
    store: Store,
    saver: Option<Saver>,
    /// `total_changes` when the file was last written: anything above it is
    /// in memory only.
    saved: Cell<u64>,
    saving: Cell<bool>,
}

impl ClientRepo {
    /// Open a database file's bytes, such as a snapshot. Nothing is written
    /// anywhere until a saver is given ([`ClientRepo::saving_with`]).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if !bytes.starts_with(MAGIC) {
            return Err(RepoError::Refused("this is not a database".into()));
        }
        // A file left in WAL mode opens in memory only once it says it is
        // not: bytes 18 and 19 are the write and read versions, 2 for WAL.
        // A snapshot is already 1 (S10); a backup copied over by hand is not.
        let mut file = bytes.to_vec();
        if file.len() > 19 && file[18] == 2 && file[19] == 2 {
            file[18] = 1;
            file[19] = 1;
        }
        let mut conn = Connection::open_in_memory().ctx("opening the device's database")?;
        conn.deserialize_read_exact(MAIN_DB, file.as_slice(), file.len(), false)
            .ctx("reading the device's database")?;
        conn.execute_batch("PRAGMA foreign_keys = OFF")
            .ctx("opening the device's database")?;
        // Deserializing checks nothing; the first read does.
        conn.query_row("SELECT COUNT(*) FROM sqlite_schema", [], |_| Ok(()))
            .ctx("reading the device's database")?;
        Ok(Self {
            saved: Cell::new(conn.total_changes()),
            store: Store::new(conn),
            saver: None,
            saving: Cell::new(false),
        })
    }

    /// Write the database back with `saver` after every change.
    pub fn saving_with(mut self, saver: Saver) -> Self {
        self.saver = Some(saver);
        self
    }

    /// The whole database as a file, as [`ClientRepo::from_bytes`] reads it.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let data = self
            .store
            .conn
            .serialize(MAIN_DB)
            .ctx("copying the device's database")?;
        Ok(data.to_vec())
    }

    /// The newest migration this file was made with: the number a sync
    /// compares with the server's (S11), as the snapshot's
    /// `_sqlx_migrations` recorded it.
    pub fn schema(&self) -> Result<Option<i64>> {
        self.store
            .conn
            .query_row(
                "SELECT MAX(version) FROM _sqlx_migrations WHERE success",
                [],
                |row| row.get(0),
            )
            .ctx("reading the schema version")
    }

    /// Whether every change so far has reached the saver.
    pub fn is_saved(&self) -> bool {
        self.store.conn.total_changes() == self.saved.get()
    }

    /// Write the file if anything changed since it was last written.
    ///
    /// Called after every trait method, so a read costs one comparison. A
    /// change made while a write is under way is picked up by that write's
    /// loop rather than starting a second one, which could finish first and
    /// leave the older copy in place.
    pub async fn flush(&self) -> Result<()> {
        let Some(saver) = &self.saver else {
            return Ok(());
        };
        if self.saving.replace(true) {
            return Ok(());
        }
        let result = async {
            loop {
                let seen = self.store.conn.total_changes();
                if seen == self.saved.get() {
                    return Ok(());
                }
                saver(self.to_bytes()?).await?;
                self.saved.set(seen);
            }
        }
        .await;
        self.saving.set(false);
        result
    }

    /// A method's answer, once whatever it changed is saved.
    async fn saved<T>(&self, answer: Result<T>) -> Result<T> {
        let answer = answer?;
        self.flush().await?;
        Ok(answer)
    }
}

// Each method runs the store's, then saves if it wrote anything: the same
// thin index as `tt_repo_sqlite`'s, so the two read side by side.
impl LocalRepo for ClientRepo {
    async fn health(&self) -> Health {
        self.store.health()
    }

    async fn schema_version(&self) -> Result<Option<i64>> {
        self.store.schema_version()
    }

    async fn create_user(&self, new_user: NewUser, now: DateTime<Utc>) -> Result<User> {
        self.saved(self.store.create_user(new_user, now)).await
    }

    async fn credentials_by_email(&self, email: &str) -> Result<Option<Credentials>> {
        self.store.credentials_by_email(email)
    }

    async fn user_by_id(&self, id: i64) -> Result<Option<User>> {
        self.store.user_by_id(id)
    }

    async fn password_hash(&self, user_id: i64) -> Result<Option<String>> {
        self.store.password_hash(user_id)
    }

    async fn set_password_hash(&self, user_id: i64, hash: &str, now: DateTime<Utc>) -> Result<()> {
        self.saved(self.store.set_password_hash(user_id, hash, now))
            .await
    }

    async fn record_login(&self, user_id: i64, now: DateTime<Utc>) -> Result<()> {
        self.saved(self.store.record_login(user_id, now)).await
    }

    async fn has_any_user(&self) -> Result<bool> {
        self.store.has_any_user()
    }

    async fn create_session(&self, session: &Session, now: DateTime<Utc>) -> Result<()> {
        self.saved(self.store.create_session(session, now)).await
    }

    async fn session_user(
        &self,
        session_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<(Session, User)>> {
        // May delete an expired session.
        self.saved(self.store.session_user(session_id, now)).await
    }

    async fn delete_session(&self, session_id: &str) -> Result<()> {
        self.saved(self.store.delete_session(session_id)).await
    }

    async fn purge_expired_sessions(&self, now: DateTime<Utc>) -> Result<u64> {
        self.saved(self.store.purge_expired_sessions(now)).await
    }

    async fn touch_device(
        &self,
        device_uuid: &str,
        user: Option<&User>,
        now: DateTime<Utc>,
    ) -> Result<Device> {
        self.saved(self.store.touch_device(device_uuid, user, now))
            .await
    }

    async fn device_by_uuid(&self, device_uuid: &str) -> Result<Option<Device>> {
        self.store.device_by_uuid(device_uuid)
    }

    async fn record_clock_offset(
        &self,
        device_uuid: &str,
        offset_ms: i64,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.saved(self.store.record_clock_offset(device_uuid, offset_ms, now))
            .await
    }

    async fn list_devices(&self) -> Result<Vec<Device>> {
        self.store.list_devices()
    }

    async fn rename_device(&self, id: i64, name: &str, now: DateTime<Utc>) -> Result<()> {
        self.saved(self.store.rename_device(id, name, now)).await
    }

    async fn list_scouts(&self) -> Result<Vec<Scout>> {
        self.store.list_scouts()
    }

    async fn upsert_event(&self, event: &Event, now: DateTime<Utc>) -> Result<()> {
        self.saved(self.store.upsert_event(event, now)).await
    }

    async fn event(&self, key: &str) -> Result<Option<Event>> {
        self.store.event(key)
    }

    async fn list_events(&self) -> Result<Vec<Event>> {
        self.store.list_events()
    }

    async fn events_for_team(&self, team_number: i32) -> Result<Vec<Event>> {
        self.store.events_for_team(team_number)
    }

    async fn active_events(
        &self,
        date: chrono::NaiveDate,
        lookahead_days: i64,
    ) -> Result<Vec<Event>> {
        self.store.active_events(date, lookahead_days)
    }

    async fn upsert_team(&self, team: &Team, now: DateTime<Utc>) -> Result<()> {
        self.saved(self.store.upsert_team(team, now)).await
    }

    async fn team(&self, number: i32) -> Result<Option<Team>> {
        self.store.team(number)
    }

    async fn event_teams(&self, event_key: &str) -> Result<Vec<Team>> {
        self.store.event_teams(event_key)
    }

    async fn link_event_team(
        &self,
        event_key: &str,
        team_number: i32,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.saved(self.store.link_event_team(event_key, team_number, now))
            .await
    }

    async fn upsert_match(&self, record: &MatchRecord, now: DateTime<Utc>) -> Result<()> {
        self.saved(self.store.upsert_match(record, now)).await
    }

    async fn match_by_key(&self, key: &str) -> Result<Option<MatchRecord>> {
        self.store.match_by_key(key)
    }

    async fn event_matches(&self, event_key: &str) -> Result<Vec<MatchRecord>> {
        self.store.event_matches(event_key)
    }

    async fn team_matches(&self, event_key: &str, team_number: i32) -> Result<Vec<MatchRecord>> {
        self.store.team_matches(event_key, team_number)
    }

    async fn event_assignments(&self, event_key: &str) -> Result<Vec<Assignment>> {
        self.store.event_assignments(event_key)
    }

    async fn set_assignments(
        &self,
        assignments: &[NewAssignment],
        assigned_by: i64,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.saved(self.store.set_assignments(assignments, assigned_by, now))
            .await
    }

    async fn unassign(&self, match_key: &str, team_number: i32) -> Result<()> {
        self.saved(self.store.unassign(match_key, team_number))
            .await
    }

    async fn clear_assignments(&self, event_key: &str, match_key: Option<&str>) -> Result<u64> {
        self.saved(self.store.clear_assignments(event_key, match_key))
            .await
    }

    async fn upsert_team_stats(&self, stats: &TeamEventStats, now: DateTime<Utc>) -> Result<()> {
        self.saved(self.store.upsert_team_stats(stats, now)).await
    }

    async fn team_stats(
        &self,
        event_key: &str,
        team_number: i32,
    ) -> Result<Option<TeamEventStats>> {
        self.store.team_stats(event_key, team_number)
    }

    async fn event_stats(&self, event_key: &str) -> Result<Vec<TeamEventStats>> {
        self.store.event_stats(event_key)
    }

    async fn record_standings(
        &self,
        event_key: &str,
        standings: &[Standing],
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.saved(self.store.record_standings(event_key, standings, now))
            .await
    }

    async fn record_observation(
        &self,
        observation: &NewObservation,
        now: DateTime<Utc>,
    ) -> Result<Recorded> {
        self.saved(self.store.record_observation(observation, now))
            .await
    }

    async fn observed_teams(&self, match_key: &str, scouter_id: i64) -> Result<Vec<i32>> {
        self.store.observed_teams(match_key, scouter_id)
    }

    async fn recorded_by(&self, event_key: &str, scouter_id: i64) -> Result<Vec<(String, i32)>> {
        self.store.recorded_by(event_key, scouter_id)
    }

    async fn event_sightings(&self, event_key: &str) -> Result<Vec<Sighting>> {
        self.store.event_sightings(event_key)
    }

    async fn weight_overrides(&self) -> Result<WeightOverrides> {
        self.store.weight_overrides()
    }

    async fn replace_weight_overrides(
        &self,
        overrides: &WeightOverrides,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.saved(self.store.replace_weight_overrides(overrides, now))
            .await
    }

    async fn pending_observations(&self, event_key: &str) -> Result<Vec<StoredObservation>> {
        self.store
            .observations_in_state(event_key, ReviewState::Pending)
    }

    async fn approved_observations(&self, event_key: &str) -> Result<Vec<StoredObservation>> {
        self.store
            .observations_in_state(event_key, ReviewState::Approved)
    }

    async fn observation(&self, id: i64) -> Result<Option<StoredObservation>> {
        self.store.observation(id)
    }

    async fn review_observation(
        &self,
        id: i64,
        decision: &Decision,
        reviewer_id: i64,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.saved(
            self.store
                .review_observation(id, decision, reviewer_id, now),
        )
        .await
    }

    async fn reopen_observation(
        &self,
        id: i64,
        reopener_id: i64,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        self.saved(self.store.reopen_observation(id, reopener_id, now))
            .await
    }

    async fn declined_for(
        &self,
        event_key: &str,
        scouter_id: i64,
    ) -> Result<Vec<StoredObservation>> {
        self.store.declined_for(event_key, scouter_id)
    }

    async fn pick_list(&self, owning_team: i32, event_key: &str) -> Result<Vec<Entry>> {
        self.store.pick_list(owning_team, event_key)
    }

    async fn pick_list_doc(
        &self,
        owning_team: i32,
        event_key: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<u8>> {
        // Stores a document made from the rows, the first time.
        self.saved(self.store.pick_list_doc(owning_team, event_key, now))
            .await
    }

    async fn merge_pick_list(
        &self,
        owning_team: i32,
        event_key: &str,
        update: &[u8],
        now: DateTime<Utc>,
    ) -> Result<Vec<Entry>> {
        self.saved(
            self.store
                .merge_pick_list(owning_team, event_key, update, now),
        )
        .await
    }

    async fn append_upstream(&self, entry: &NewUpstream) -> Result<Option<i64>> {
        self.saved(self.store.append_upstream(entry)).await
    }

    async fn upstream_since(&self, after: i64, limit: i64) -> Result<Vec<UpstreamEntry>> {
        self.store.upstream_since(after, limit)
    }

    async fn latest_upstream(&self, api: &str, path: &str) -> Result<Option<UpstreamEntry>> {
        self.store.latest_upstream(api, path)
    }

    async fn changes_since(
        &self,
        after: i64,
        limit: i64,
        settled_before: DateTime<Utc>,
    ) -> Result<Vec<Change>> {
        self.store.changes_since(after, limit, settled_before)
    }

    async fn log_heads(&self) -> Result<(i64, i64)> {
        self.store.log_heads()
    }
}

//! Migration runner (D11).
//!
//! # The bug this is designed against
//!
//! The retired implementation defaulted `TEALTEAM_ENV` to `test`, and `test`
//! dropped the migration-history table on boot while the first migration opened
//! with `DROP TABLE ... CASCADE` on every table. One unset environment variable
//! erased an event's scouting data (REBUILD_SPEC.md 12.10).
//!
//! So [`apply`] only ever moves **forward**. There is no code path here that
//! can drop anything, and nothing else in the workspace changes the schema.
//!
//! Migrations are embedded at compile time, so the deployed binary carries its
//! own schema and there is no `migrations/` directory to lose on the Pi.
//!
//! # The history table keeps sqlx's name and shape
//!
//! This runner replaced sqlx's. Databases in the field, their backups, and the
//! snapshots on devices already have a `_sqlx_migrations` table, and a device
//! reads its schema number from it (`tt_client::ClientRepo::schema`). So the
//! table, its columns, and the checksum (SHA-384 of the file) are kept exactly:
//! a database made by the old runner opens here with nothing to convert, and
//! one made here would still open in a build from before the change.

use std::time::Instant;

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha384};
use tracing::info;
use tt_repo::{RepoError, Result};

use crate::SqliteRepo;

/// One embedded migration file.
pub struct Migration {
    /// The number its file name starts with.
    pub version: i64,
    /// The rest of the name, underscores as spaces.
    pub description: &'static str,
    pub sql: &'static str,
}

macro_rules! migrations {
    ($(($version:literal, $description:literal, $file:literal)),* $(,)?) => {
        &[$(Migration {
            version: $version,
            description: $description,
            sql: include_str!(concat!("../migrations/", $file)),
        }),*]
    };
}

/// Every migration, oldest first. **Add a new file's line here**: a test
/// fails the build if `migrations/` holds a file this list does not, or the
/// number and description do not match its name.
///
/// Never edit one that has been applied anywhere. Its checksum is recorded in
/// each database, and [`apply`] refuses a file that no longer matches.
pub static MIGRATIONS: &[Migration] = migrations![
    (1, "initial", "0001_initial.sql"),
    (2, "presence", "0002_presence.sql"),
    (3, "upstream", "0003_upstream.sql"),
    (4, "changes", "0004_changes.sql"),
    (5, "clock", "0005_clock.sql"),
    (6, "pick list docs", "0006_pick_list_docs.sql"),
    (7, "bundles", "0007_bundles.sql"),
    (8, "token key", "0008_token_key.sql"),
    (9, "refused", "0009_refused.sql"),
    (10, "alliance size", "0010_alliance_size.sql"),
    (11, "ftc upstream", "0011_ftc_upstream.sql"),
    (12, "token epochs", "0012_token_epochs.sql"),
];

/// The newest migration this build carries: the schema it expects (S11).
///
/// This, not `PRAGMA user_version` (which no migration sets), is the number a
/// client's sync must agree with: rows in the change log are shaped by it.
pub fn latest() -> i64 {
    MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0)
}

/// Apply any migrations the database has not seen. Forward only.
///
/// Safe to call on every boot, including when nothing has changed.
pub async fn apply(repo: &SqliteRepo) -> Result<()> {
    let (before, after) = repo.run(|store| {
        let before = applied_count(&store.conn);
        apply_to(&store.conn, MIGRATIONS).map_err(|e| {
            // The most common cause by far is an edited migration failing its
            // checksum, so say what to do about that.
            RepoError::Query(format!(
                "migration failed ({e}). If a migration file was edited after being \
                 applied, revert it and add a new one instead."
            ))
        })?;
        Ok((before, applied_count(&store.conn)))
    })?;
    match after.saturating_sub(before) {
        0 => info!("schema up to date ({after} migration(s) applied)"),
        n => info!("applied {n} migration(s), schema now at {after}"),
    }
    Ok(())
}

/// How many migrations a database records. 0 before the history table
/// exists, which is the honest answer.
pub(crate) fn applied_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM _sqlx_migrations", [], |row| {
        row.get(0)
    })
    .unwrap_or(0)
}

fn checksum(sql: &str) -> Vec<u8> {
    Sha384::digest(sql.as_bytes()).to_vec()
}

/// Bring `conn` up to `migrations`, each in a transaction of its own with its
/// history row, so a migration is either applied and recorded or neither.
fn apply_to(conn: &Connection, migrations: &[Migration]) -> std::result::Result<(), String> {
    let sql = |e: rusqlite::Error| e.to_string();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _sqlx_migrations ( \
             version BIGINT PRIMARY KEY, \
             description TEXT NOT NULL, \
             installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, \
             success BOOLEAN NOT NULL, \
             checksum BLOB NOT NULL, \
             execution_time BIGINT NOT NULL)",
    )
    .map_err(sql)?;

    // A database from a newer build has rows this one cannot account for.
    // Running on would mean writing rows in an older shape into it.
    let unknown: Option<i64> = conn
        .query_row(
            "SELECT MAX(version) FROM _sqlx_migrations WHERE version > ?",
            [migrations.iter().map(|m| m.version).max().unwrap_or(0)],
            |row| row.get(0),
        )
        .map_err(sql)?;
    if let Some(version) = unknown {
        return Err(format!(
            "the database is at migration {version}, which this build does not have: \
             it was last opened by a newer build"
        ));
    }

    for migration in migrations {
        let recorded: Option<(bool, Vec<u8>)> = conn
            .query_row(
                "SELECT success, checksum FROM _sqlx_migrations WHERE version = ?",
                [migration.version],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql)?;
        match recorded {
            Some((true, recorded)) if recorded == checksum(migration.sql) => continue,
            Some((true, _)) => {
                return Err(format!(
                    "migration {} was applied before, and its file has changed since",
                    migration.version
                ));
            }
            Some((false, _)) => {
                return Err(format!(
                    "migration {} is recorded as half applied",
                    migration.version
                ));
            }
            None => {}
        }
        let started = Instant::now();
        let tx = conn.unchecked_transaction().map_err(sql)?;
        tx.execute_batch(migration.sql)
            .map_err(|e| format!("in migration {}: {e}", migration.version))?;
        tx.execute(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, \
                                           execution_time) \
             VALUES (?, ?, TRUE, ?, ?)",
            params![
                migration.version,
                migration.description,
                checksum(migration.sql),
                i64::try_from(started.elapsed().as_nanos()).unwrap_or(i64::MAX),
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fresh() -> SqliteRepo {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        apply(&repo).await.expect("migrate");
        repo
    }

    /// A bare connection, for a test that applies migrations by hand.
    fn bare() -> Connection {
        Connection::open_in_memory().expect("open")
    }

    #[test]
    fn the_list_is_the_migrations_folder() {
        let mut files: Vec<String> =
            std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations"))
                .expect("the migrations folder")
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
        files.sort();
        let listed: Vec<String> = MIGRATIONS
            .iter()
            .map(|m| format!("{:04}_{}.sql", m.version, m.description.replace(' ', "_")))
            .collect();
        assert_eq!(
            listed, files,
            "every file in migrations/ needs its line in MIGRATIONS, in order"
        );
    }

    #[tokio::test]
    async fn migrations_apply_to_an_empty_database() {
        let repo = fresh().await;
        let tables: Vec<String> = repo
            .with(|c| {
                c.prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'table' \
                     AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '\\_%' ESCAPE '\\' \
                     ORDER BY name",
                )?
                .query_map([], |row| row.get(0))?
                .collect()
            })
            .expect("list tables");

        assert_eq!(
            tables,
            vec![
                "bundle_imports",
                "changes",
                "devices",
                "event_teams",
                "events",
                "handoff_scans",
                "matches",
                "observations",
                "pick_list_docs",
                "pick_list_entries",
                "refused_entries",
                "scout_assignments",
                "scouting_point_weights",
                "sessions",
                "sync_state",
                "team_event_stats",
                "teams",
                "token_epochs",
                "token_key",
                "upstream",
                "users",
            ]
        );
    }

    #[tokio::test]
    async fn the_history_is_recorded_as_sqlx_recorded_it() {
        // Devices read their schema number from this table, and a database
        // from before the change of runner must look no different.
        let repo = fresh().await;
        let rows: Vec<(i64, String, bool, Vec<u8>)> = repo
            .with(|c| {
                c.prepare(
                    "SELECT version, description, success, checksum FROM _sqlx_migrations \
                     ORDER BY version",
                )?
                .query_map([], |row| row.try_into())?
                .collect()
            })
            .unwrap();
        assert_eq!(rows.len(), MIGRATIONS.len());
        assert_eq!(rows[5].0, 6);
        assert_eq!(rows[5].1, "pick list docs");
        assert!(rows.iter().all(|row| row.2));
        assert_eq!(rows[0].3.len(), 48, "SHA-384");
        assert_eq!(rows[0].3, checksum(MIGRATIONS[0].sql));
    }

    #[test]
    fn an_edited_migration_is_refused() {
        let conn = bare();
        let was = [Migration {
            version: 1,
            description: "one",
            sql: "CREATE TABLE t (n INTEGER);",
        }];
        apply_to(&conn, &was).expect("first");
        apply_to(&conn, &was).expect("unchanged is a no-op");
        let edited = [Migration {
            version: 1,
            description: "one",
            sql: "CREATE TABLE t (n TEXT);",
        }];
        let err = apply_to(&conn, &edited).unwrap_err();
        assert!(err.contains("has changed since"), "{err}");
    }

    #[test]
    fn a_failed_migration_leaves_nothing_behind() {
        let conn = bare();
        let broken = [Migration {
            version: 1,
            description: "one",
            sql: "CREATE TABLE t (n INTEGER); CREATE TABLE t (again INTEGER);",
        }];
        assert!(apply_to(&conn, &broken).is_err());
        assert_eq!(applied_count(&conn), 0, "not recorded");
        let made: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 't'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(made, 0, "and its first statement was rolled back");
    }

    #[test]
    fn a_database_from_a_newer_build_is_refused() {
        let conn = bare();
        let newer = [
            Migration {
                version: 1,
                description: "one",
                sql: "CREATE TABLE a (n INTEGER);",
            },
            Migration {
                version: 2,
                description: "two",
                sql: "CREATE TABLE b (n INTEGER);",
            },
        ];
        apply_to(&conn, &newer).expect("the newer build");
        let err = apply_to(&conn, &newer[..1]).unwrap_err();
        assert!(err.contains("newer build"), "{err}");
    }

    #[tokio::test]
    async fn dead_tables_from_the_retired_schema_are_not_recreated() {
        // awards and zebra_data existed for years and nothing ever wrote them.
        let repo = fresh().await;
        let count: i64 = repo
            .with(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('awards', 'zebra_data')",
                    [],
                    |row| row.get(0),
                )
            })
            .expect("query");
        assert_eq!(count, 0);
    }

    #[test]
    fn the_ftc_migration_keeps_the_log_and_its_cursor() {
        // Every migration before 0011 by hand, then a log with a pruned head.
        let conn = bare();
        for m in MIGRATIONS.iter().filter(|m| m.version < 11) {
            conn.execute_batch(m.sql).expect("an older migration");
        }
        for path in ["/a", "/b", "/c"] {
            conn.execute(
                "INSERT INTO upstream (api, path, body, fetched_at) VALUES ('tba', ?, '[]', 'now')",
                [path],
            )
            .expect("insert");
        }
        conn.execute("DELETE FROM upstream WHERE path = '/c'", [])
            .expect("prune");
        let ftc = MIGRATIONS.iter().find(|m| m.version == 11).expect("0011");
        conn.execute_batch(ftc.sql).expect("0011");

        let kept: Vec<(i64, String)> = conn
            .prepare("SELECT seq, path FROM upstream ORDER BY seq")
            .unwrap()
            .query_map([], |row| row.try_into())
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .expect("rows");
        assert_eq!(kept, [(1, "/a".to_string()), (2, "/b".to_string())]);
        let next: i64 = conn
            .query_row(
                "INSERT INTO upstream (api, path, body, fetched_at) \
                 VALUES ('ftc', '/d', '{}', 'now') RETURNING seq",
                [],
                |row| row.get(0),
            )
            .expect("an ftc row");
        assert_eq!(
            next, 4,
            "seq 3 was handed out before, so it is never reused"
        );
        let other = conn.execute(
            "INSERT INTO upstream (api, path, body, fetched_at) VALUES ('x', '/e', '{}', 'now')",
            [],
        );
        assert!(other.is_err(), "the CHECK still holds");
    }

    #[tokio::test]
    async fn applying_twice_is_a_no_op() {
        let repo = fresh().await;
        apply(&repo).await.expect("second apply must succeed");
    }

    #[tokio::test]
    async fn tables_are_strict() {
        // STRICT rejects a string in an INTEGER column instead of silently
        // storing it, which is worth having on a schema students will extend.
        let repo = fresh().await;
        let result = repo.with(|c| {
            c.execute(
                "INSERT INTO teams (team_number, name, created_at, updated_at) \
                 VALUES ('not a number', 'X', ?1, ?1)",
                [NOW],
            )
        });
        assert!(result.is_err(), "STRICT should reject a non-integer key");
    }

    #[tokio::test]
    async fn email_uniqueness_ignores_case() {
        let repo = fresh().await;
        let insert = |email: &str| {
            repo.with(|c| {
                c.execute(
                    "INSERT INTO users (email, name, password_hash, created_at, updated_at) \
                     VALUES (?1, 'Scout', 'x', ?2, ?2)",
                    [email, NOW],
                )
            })
        };

        insert("Scout@example.com").expect("first insert");
        assert!(
            insert("scout@example.com").is_err(),
            "differing only in case must collide"
        );
    }

    #[tokio::test]
    async fn an_assignment_needs_a_scout_or_a_device() {
        let repo = fresh().await;
        seed_match(&repo);

        let result = repo.with(|c| {
            c.execute(
                "INSERT INTO scout_assignments \
                   (match_key, team_number, event_key, created_at, updated_at) \
                 VALUES ('2026test_qm1', 10101, '2026test', ?1, ?1)",
                [NOW],
            )
        });

        assert!(result.is_err(), "CHECK should reject an unassigned row");
    }

    #[tokio::test]
    async fn observations_reject_an_unknown_review_state() {
        let repo = fresh().await;
        seed_match(&repo);
        assert!(insert_observation(&repo, "rejected", Some(1)).is_err());
        assert!(insert_observation(&repo, "declined", Some(1)).is_ok());
    }

    #[tokio::test]
    async fn a_scout_cannot_double_submit_for_one_robot_in_one_match() {
        let repo = fresh().await;
        seed_match(&repo);

        insert_observation(&repo, "pending", Some(1)).expect("first");
        assert!(
            insert_observation(&repo, "pending", Some(1)).is_err(),
            "second live observation from the same scout must collide"
        );
    }

    #[tokio::test]
    async fn a_declined_observation_does_not_block_a_corrected_resubmission() {
        // The coverage index excludes declined rows precisely so this works.
        let repo = fresh().await;
        seed_match(&repo);

        insert_observation(&repo, "declined", Some(1)).expect("declined");
        insert_observation(&repo, "pending", Some(1))
            .expect("resubmission after a decline must be allowed");
    }

    #[tokio::test]
    async fn deleting_an_event_cascades_to_its_matches_and_observations() {
        let repo = fresh().await;
        seed_match(&repo);
        insert_observation(&repo, "approved", Some(1)).expect("observation");

        repo.with(|c| c.execute("DELETE FROM events WHERE tba_key = '2026test'", []))
            .expect("delete event");

        let remaining: i64 = repo
            .with(|c| c.query_row("SELECT COUNT(*) FROM observations", [], |row| row.get(0)))
            .expect("count");
        assert_eq!(remaining, 0, "foreign keys must actually cascade");
    }

    // ── Fixtures ────────────────────────────────────────────────────────────

    const NOW: &str = "2026-03-14T12:00:00Z";

    fn seed_match(repo: &SqliteRepo) {
        repo.with(|c| {
            c.execute(
                "INSERT INTO teams (team_number, name, created_at, updated_at) \
                 VALUES (10101, 'Teal Team', ?1, ?1)",
                [NOW],
            )?;
            c.execute(
                "INSERT INTO events (tba_key, name, created_at, updated_at) \
                 VALUES ('2026test', 'Test Event', ?1, ?1)",
                [NOW],
            )?;
            c.execute(
                "INSERT INTO matches (tba_key, event_key, comp_level, set_number, match_number, \
                                      created_at, updated_at) \
                 VALUES ('2026test_qm1', '2026test', 'qm', 1, 1, ?1, ?1)",
                [NOW],
            )?;
            c.execute(
                "INSERT INTO users (id, email, name, password_hash, created_at, updated_at) \
                 VALUES (1, 'a@b.c', 'Scout', 'x', ?1, ?1)",
                [NOW],
            )
        })
        .expect("seed");
    }

    fn insert_observation(repo: &SqliteRepo, state: &str, scouter: Option<i64>) -> Result<usize> {
        repo.with(|c| {
            c.execute(
                "INSERT INTO observations \
                   (client_record_id, match_key, team_number, event_key, alliance, payload, \
                    schema_version, scouter_id, review_state, observed_at, created_at, updated_at) \
                 VALUES (?1, '2026test_qm1', 10101, '2026test', 'red', '{}', 1, ?2, ?3, ?4, ?4, ?4)",
                params![uuid_like(), scouter, state, NOW],
            )
        })
    }

    /// Unique-enough stand-in; real ids are UUIDv7 from the client.
    fn uuid_like() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        format!("test-{:016x}", N.fetch_add(1, Ordering::Relaxed))
    }
}

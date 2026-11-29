//! Outbox entries the Pi refused (C10), kept for the lead scout.
//!
//! A push (C7) answers each entry it cannot record with a reason, and the
//! device keeps the entry. That alone leaves it on one tablet, in the pocket
//! of a scout who cannot fix the schedule. So the Pi keeps its own copy here,
//! and the lead scout's page lists the ones nobody has dealt with yet.
//!
//! Server-only: no change log, no snapshot. What a lead does with one comes
//! back to the device the ordinary way, as an observation under the same
//! record id, which clears the device's entry.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};
use tt_core::outbox::QueuedObservation;
use tt_core::season::{parse_payload, payload_to_json};
use tt_repo::Result;
use tt_sql::sql::{Context, to_sql, ts_column};

use crate::SqliteRepo;

/// A refusal to keep: the entry as pushed, and what the push knew.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRefusal {
    /// `observed_at` already on the Pi's clock.
    pub entry: QueuedObservation,
    pub scouter_id: Option<i64>,
    pub device_id: Option<i64>,
    pub submitting_team: Option<i32>,
    pub reason: String,
}

/// What a lead did with a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Recorded as this observation.
    Recorded(i64),
    Dismissed,
}

/// A kept refusal, with names for the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub id: i64,
    pub entry: QueuedObservation,
    pub scouter_id: Option<i64>,
    /// `None` when the account is gone.
    pub scouter_name: Option<String>,
    pub device_id: Option<i64>,
    /// The tablet's name, or "Device" and the start of its id.
    pub device_name: Option<String>,
    pub submitting_team: Option<i32>,
    pub reason: String,
    pub refused_at: DateTime<Utc>,
    /// `None` while it waits for a lead.
    pub resolution: Option<Resolution>,
    pub resolved_by: Option<String>,
    pub resolved_at: Option<DateTime<Utc>>,
}

const SELECT: &str = "SELECT r.*, u.name AS scouter_name, d.name AS device_name, \
         d.device_uuid, b.name AS resolver_name \
     FROM refused_entries r \
     LEFT JOIN users u ON u.id = r.scouter_id \
     LEFT JOIN devices d ON d.id = r.device_id \
     LEFT JOIN users b ON b.id = r.resolved_by";

fn from_row(row: &Row) -> rusqlite::Result<Refusal> {
    let id: i64 = row.get("id")?;
    let ts = |column: &str| row.get(column).map(ts_column);
    let device_name = match (
        row.get::<_, Option<String>>("device_name")?
            .filter(|n| !n.trim().is_empty()),
        row.get::<_, Option<String>>("device_uuid")?,
    ) {
        (Some(name), _) => Some(name.trim().to_string()),
        (None, Some(uuid)) => Some(format!(
            "Device {}",
            uuid.chars().take(8).collect::<String>()
        )),
        (None, None) => None,
    };
    let resolution = match row.get::<_, Option<String>>("resolution")?.as_deref() {
        Some("recorded") => Some(Resolution::Recorded(
            row.get::<_, Option<i64>>("observation_id")?
                .unwrap_or_default(),
        )),
        Some(_) => Some(Resolution::Dismissed),
        None => None,
    };
    Ok(Refusal {
        id,
        entry: QueuedObservation {
            client_record_id: row.get("client_record_id")?,
            match_key: row.get("match_key")?,
            team_number: row.get("team_number")?,
            payload: parse_payload(&row.get::<_, String>("payload")?).unwrap_or_else(|e| {
                tracing::warn!("refused entry {id} has an unreadable payload: {e}");
                Default::default()
            }),
            schema_version: row.get("schema_version")?,
            observed_at: ts("observed_at")?.unwrap_or_default(),
        },
        scouter_id: row.get("scouter_id")?,
        scouter_name: row.get("scouter_name")?,
        device_id: row.get("device_id")?,
        device_name,
        submitting_team: row.get("submitting_team")?,
        reason: row.get("reason")?,
        refused_at: ts("refused_at")?.unwrap_or_default(),
        resolution,
        resolved_by: row.get("resolver_name")?,
        resolved_at: ts("resolved_at")?,
    })
}

impl SqliteRepo {
    /// Keep a refusal. The same entry refused again, say from an exported
    /// outbox pushed later, gets the newer reason while it still waits, and
    /// is left alone once a lead has dealt with it. Only the scout who sent
    /// it refreshes it: another's entry under the same record id is dropped,
    /// not let rewrite theirs.
    pub async fn keep_refusal(&self, refusal: &NewRefusal, now: DateTime<Utc>) -> Result<()> {
        let entry = &refusal.entry;
        self.run(|store| {
            store
                .conn
                .execute(
                    "INSERT INTO refused_entries (client_record_id, match_key, team_number, \
                         payload, schema_version, observed_at, scouter_id, device_id, \
                         submitting_team, reason, refused_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                     ON CONFLICT (client_record_id) DO UPDATE SET \
                         reason = excluded.reason, refused_at = excluded.refused_at \
                     WHERE resolution IS NULL AND scouter_id IS excluded.scouter_id",
                    params![
                        entry.client_record_id,
                        entry.match_key,
                        entry.team_number,
                        payload_to_json(&entry.payload),
                        entry.schema_version,
                        to_sql(entry.observed_at),
                        refusal.scouter_id,
                        refusal.device_id,
                        refusal.submitting_team,
                        refusal.reason,
                        to_sql(now),
                    ],
                )
                .ctx("keeping a refused entry")?;
            Ok(())
        })
    }

    /// Refusals no lead has dealt with, oldest first.
    pub async fn open_refusals(&self) -> Result<Vec<Refusal>> {
        self.run(|store| {
            store.all(
                &format!("{SELECT} WHERE r.resolution IS NULL ORDER BY r.id"),
                [],
                from_row,
                "reading refused entries",
            )
        })
    }

    /// How many refusals wait for a lead: all of them, or `scouter`'s, for
    /// the connection chip (C10b). Every page asks, so this reads no rows.
    pub async fn open_refusal_count(&self, scouter: Option<i64>) -> Result<usize> {
        self.run(|store| {
            let count: i64 = store
                .conn
                .prepare_cached(
                    "SELECT COUNT(*) FROM refused_entries \
                     WHERE resolution IS NULL AND (?1 IS NULL OR scouter_id = ?1)",
                )
                .and_then(|mut statement| statement.query_row([scouter], |row| row.get(0)))
                .ctx("counting refused entries")?;
            Ok(usize::try_from(count).unwrap_or_default())
        })
    }

    pub async fn refusal(&self, id: i64) -> Result<Option<Refusal>> {
        self.run(|store| {
            store
                .conn
                .query_row(&format!("{SELECT} WHERE r.id = ?"), [id], from_row)
                .optional()
                .ctx("reading a refused entry")
        })
    }

    /// Mark a refusal dealt with. `false` when someone already had.
    pub async fn resolve_refusal(
        &self,
        id: i64,
        resolution: Resolution,
        by: i64,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let (word, observation) = match resolution {
            Resolution::Recorded(observation) => ("recorded", Some(observation)),
            Resolution::Dismissed => ("dismissed", None),
        };
        self.run(|store| {
            let done = store
                .conn
                .execute(
                    "UPDATE refused_entries \
                     SET resolution = ?, observation_id = ?, resolved_by = ?, resolved_at = ? \
                     WHERE id = ? AND resolution IS NULL",
                    params![word, observation, by, to_sql(now), id],
                )
                .ctx("resolving a refused entry")?;
            Ok(done == 1)
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use tt_core::season::Value;
    use tt_repo::{NewUser, Repo};

    use super::*;

    fn at(minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 14, 10, minute, 0).unwrap()
    }

    fn refusal(record_id: &str, reason: &str) -> NewRefusal {
        NewRefusal {
            entry: QueuedObservation {
                client_record_id: record_id.into(),
                match_key: "2026now_qm99".into(),
                team_number: 254,
                payload: [("launched".to_string(), Value::Count(9))].into(),
                schema_version: 1,
                observed_at: at(1),
            },
            scouter_id: Some(1),
            device_id: None,
            submitting_team: Some(10101),
            reason: reason.into(),
        }
    }

    #[tokio::test]
    async fn a_refusal_waits_until_a_lead_deals_with_it_and_then_stays() {
        let repo = SqliteRepo::connect("sqlite::memory:").unwrap();
        crate::migrate::apply(&repo).await.unwrap();
        let scout = NewUser {
            email: "sam@example.com".into(),
            password_hash: "x".into(),
            name: "Sam".into(),
            team_number: Some(10101),
            roles: Default::default(),
        };
        repo.create_user(scout, at(0)).await.unwrap();
        let other = NewUser {
            email: "alex@example.com".into(),
            password_hash: "x".into(),
            name: "Alex".into(),
            team_number: Some(10101),
            roles: Default::default(),
        };
        repo.create_user(other, at(0)).await.unwrap();

        repo.keep_refusal(&refusal("r1", "not on the schedule"), at(2))
            .await
            .unwrap();
        repo.keep_refusal(&refusal("r2", "not in that match"), at(3))
            .await
            .unwrap();
        // Pushed again from an export: one row, the newer reason.
        repo.keep_refusal(&refusal("r1", "still not on the schedule"), at(4))
            .await
            .unwrap();
        // Another scout naming r2's record id does not touch Sam's row.
        repo.keep_refusal(
            &NewRefusal {
                scouter_id: Some(2),
                ..refusal("r2", "not yours")
            },
            at(4),
        )
        .await
        .unwrap();

        let open = repo.open_refusals().await.unwrap();
        assert_eq!(open.len(), 2);
        assert_eq!(open[1].reason, "not in that match");
        assert_eq!(open[1].scouter_id, Some(1));
        assert_eq!(repo.open_refusal_count(None).await.unwrap(), 2);
        assert_eq!(repo.open_refusal_count(Some(1)).await.unwrap(), 2);
        assert_eq!(repo.open_refusal_count(Some(2)).await.unwrap(), 0);
        let first = &open[0];
        assert_eq!(first.entry, refusal("r1", "").entry);
        assert_eq!(first.reason, "still not on the schedule");
        assert_eq!(first.refused_at, at(4));
        assert_eq!(first.scouter_name.as_deref(), Some("Sam"));
        assert_eq!(first.device_name, None);
        assert_eq!(first.resolution, None);

        assert!(
            repo.resolve_refusal(first.id, Resolution::Dismissed, 1, at(5))
                .await
                .unwrap()
        );
        // A second lead pressing at once finds it done.
        assert!(
            !repo
                .resolve_refusal(first.id, Resolution::Recorded(7), 1, at(6))
                .await
                .unwrap()
        );
        // And pushing it again does not reopen it.
        repo.keep_refusal(&refusal("r1", "again"), at(7))
            .await
            .unwrap();

        let open = repo.open_refusals().await.unwrap();
        assert_eq!(
            open.iter()
                .map(|r| r.entry.client_record_id.as_str())
                .collect::<Vec<_>>(),
            ["r2"]
        );
        assert_eq!(repo.open_refusal_count(None).await.unwrap(), 1);
        let done = repo.refusal(first.id).await.unwrap().unwrap();
        assert_eq!(done.resolution, Some(Resolution::Dismissed));
        assert_eq!(done.resolved_by.as_deref(), Some("Sam"));
        assert_eq!(done.resolved_at, Some(at(5)));
        assert_eq!(done.reason, "still not on the schedule");
        assert_eq!(repo.refusal(999).await.unwrap(), None);
    }
}

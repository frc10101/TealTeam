//! The upstream log (S1): FIRST and TBA responses, as received. And the
//! change log (S2), which triggers write (`migrations/0004_changes.sql`) and
//! this only reads.
//!
//! An append skips a body identical to the newest for its path, and prunes the
//! path to its newest [`UPSTREAM_KEEP_PER_PATH`], in the same transaction.
//! Both keep the log's size proportional to the number of distinct requests,
//! not to how long the server has been polling them.
//!
//! A device's snapshot keeps the newest response per path in scope, and
//! empties `changes`. Local writes refill it through the same triggers, so
//! what a device changed since its snapshot is what its `changes` holds.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use tt_repo::{Change, NewUpstream, Result, UPSTREAM_KEEP_PER_PATH, UpstreamEntry};

use crate::Store;
use crate::sql::{Context, from_sql, to_sql};

fn entry_from(row: &Row) -> rusqlite::Result<UpstreamEntry> {
    Ok(UpstreamEntry {
        seq: row.get("seq")?,
        entry: NewUpstream {
            api: row.get("api")?,
            path: row.get("path")?,
            etag: row.get("etag")?,
            body: row.get("body")?,
            fetched_at: from_sql(&row.get::<_, String>("fetched_at")?).unwrap_or_default(),
            via: row.get("via")?,
        },
    })
}

/// What an append did with a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appended {
    New(i64),
    /// The same body as the newest for its path.
    Unchanged,
    /// Fetched no later than the newest for its path. Only a bundle's rows are
    /// checked for this: the Pi's own fetches are the newest by definition.
    Stale,
}

/// Append `entry` and prune its path, inside the caller's transaction.
pub fn append_in(conn: &Connection, entry: &NewUpstream, refuse_stale: bool) -> Result<Appended> {
    let newest: Option<(String, String)> = conn
        .query_row(
            "SELECT body, fetched_at FROM upstream WHERE api = ? AND path = ? \
             ORDER BY seq DESC LIMIT 1",
            params![entry.api, entry.path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .ctx("reading the upstream log")?;
    if let Some((body, fetched_at)) = &newest {
        if *body == entry.body {
            return Ok(Appended::Unchanged);
        }
        if refuse_stale && from_sql(fetched_at).is_some_and(|newest| newest >= entry.fetched_at) {
            return Ok(Appended::Stale);
        }
    }
    let seq: i64 = conn
        .query_row(
            "INSERT INTO upstream (api, path, etag, body, fetched_at, via) \
             VALUES (?, ?, ?, ?, ?, ?) RETURNING seq",
            params![
                entry.api,
                entry.path,
                entry.etag,
                entry.body,
                to_sql(entry.fetched_at),
                entry.via,
            ],
            |row| row.get(0),
        )
        .ctx("appending to the upstream log")?;
    conn.execute(
        "DELETE FROM upstream WHERE api = ?1 AND path = ?2 AND seq NOT IN \
         (SELECT seq FROM upstream WHERE api = ?1 AND path = ?2 ORDER BY seq DESC LIMIT ?3)",
        params![entry.api, entry.path, UPSTREAM_KEEP_PER_PATH],
    )
    .ctx("pruning the upstream log")?;
    Ok(Appended::New(seq))
}

impl Store {
    pub fn append_upstream(&self, entry: &NewUpstream) -> Result<Option<i64>> {
        let tx = self
            .conn
            .unchecked_transaction()
            .ctx("appending to the upstream log")?;
        let appended = append_in(&tx, entry, false)?;
        tx.commit().ctx("appending to the upstream log")?;
        Ok(match appended {
            Appended::New(seq) => Some(seq),
            Appended::Unchanged | Appended::Stale => None,
        })
    }

    pub fn latest_upstream(&self, api: &str, path: &str) -> Result<Option<UpstreamEntry>> {
        self.conn
            .query_row(
                "SELECT seq, api, path, etag, body, fetched_at, via FROM upstream \
                 WHERE api = ? AND path = ? ORDER BY seq DESC LIMIT 1",
                params![api, path],
                entry_from,
            )
            .optional()
            .ctx("reading the upstream log")
    }

    pub fn upstream_since(&self, after: i64, limit: i64) -> Result<Vec<UpstreamEntry>> {
        self.all(
            "SELECT seq, api, path, etag, body, fetched_at, via FROM upstream \
             WHERE seq > ? ORDER BY seq LIMIT ?",
            params![after, limit],
            entry_from,
            "reading the upstream log",
        )
    }

    pub fn log_heads(&self) -> Result<(i64, i64)> {
        self.conn
            .query_row(
                "SELECT (SELECT COALESCE(MAX(seq), 0) FROM changes), \
                        (SELECT COALESCE(MAX(seq), 0) FROM upstream)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ctx("reading the log heads")
    }

    pub fn changes_since(
        &self,
        after: i64,
        limit: i64,
        settled_before: DateTime<Utc>,
    ) -> Result<Vec<Change>> {
        self.all(
            "SELECT seq, entity, entity_pk, op, payload, event_key, team_scope, created_at \
             FROM changes WHERE seq > ? AND created_at < ? ORDER BY seq LIMIT ?",
            params![after, to_sql(settled_before), limit],
            |row| {
                Ok(Change {
                    seq: row.get("seq")?,
                    entity: row.get("entity")?,
                    entity_pk: row.get("entity_pk")?,
                    op: row.get("op")?,
                    payload: row.get("payload")?,
                    event_key: row.get("event_key")?,
                    team_scope: row.get::<_, Option<i64>>("team_scope")?.map(|t| t as i32),
                    created_at: from_sql(&row.get::<_, String>("created_at")?).unwrap_or_default(),
                })
            },
            "reading the change log",
        )
    }
}

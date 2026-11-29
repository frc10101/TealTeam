//! The SQL, once: every [`tt_repo::LocalRepo`] method as a plain function
//! over one rusqlite connection.
//!
//! Two adapters run it. `tt-repo-sqlite` holds the Pi's database file and
//! calls these from the server; `tt-client` holds a device's copy in the
//! browser, where SQLite is compiled to wasm. Before this crate each had its
//! own copy of every statement, in two drivers, and a test to hold the copies
//! together. Now a query is written here and both sides get it.
//!
//! Nothing here is async and nothing here opens a file: a [`Store`] is given
//! its connection. That is what lets the crate compile to
//! `wasm32-unknown-unknown`, and what the CI boundary job checks.
//!
//! The schema these statements expect is `tt-repo-sqlite/migrations/`.

mod assignments;
mod competition;
mod observations;
mod picklist;
pub mod sql;
mod upstream;
mod users;

use rusqlite::{Connection, Params, Row};
use tt_repo::{Health, Result};

pub use rusqlite;
pub use upstream::{Appended, append_in};

use crate::sql::Context;

/// One open database, and every query the app runs on it.
pub struct Store {
    pub conn: Connection,
}

impl Store {
    pub fn new(conn: Connection) -> Self {
        Self { conn }
    }

    /// Cheap liveness probe. An unreachable database is [`Health::Down`], not
    /// an error.
    pub fn health(&self) -> Health {
        match self.conn.query_row("SELECT 1", [], |_| Ok(())) {
            Ok(()) => Health::Ready,
            Err(e) => {
                tracing::warn!("database health probe failed: {e}");
                Health::Down
            }
        }
    }

    /// `PRAGMA user_version`, or `None` when it was never set.
    pub fn schema_version(&self) -> Result<Option<i64>> {
        // A header field, so this works on an empty database with no tables
        // -- unlike a migrations table, which has to exist before it can be
        // read.
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .ctx("reading user_version")?;
        Ok((version > 0).then_some(version))
    }

    /// Every row of a query, mapped.
    pub fn all<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnMut(&Row) -> rusqlite::Result<T>,
        what: &str,
    ) -> Result<Vec<T>> {
        // Cached: the server runs the same few dozen statements all day.
        let mut statement = self.conn.prepare_cached(sql).ctx(what)?;
        statement
            .query_map(params, map)
            .and_then(|rows| rows.collect())
            .ctx(what)
    }
}

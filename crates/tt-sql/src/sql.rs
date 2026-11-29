//! What every module shares: timestamps as they are stored, and rusqlite's
//! errors as [`RepoError`]s.

use chrono::{DateTime, Utc};
use rusqlite::ErrorCode;
use rusqlite::ffi;
use tt_repo::{RepoError, Result};

/// SQLite has no native timestamp type. ISO-8601 UTC with milliseconds sorts
/// lexicographically, which is what makes `expires_at > ?` and
/// `ORDER BY created_at` work as plain string comparisons, and a row written
/// on a device compare with one pulled from the server.
pub fn to_sql(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn from_sql(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub fn ts_column(raw: Option<String>) -> Option<DateTime<Utc>> {
    raw.as_deref().and_then(from_sql)
}

pub fn query_err(context: &str, e: rusqlite::Error) -> RepoError {
    // A file that will not open is storage gone, which callers treat
    // differently from a query that ran and failed.
    match &e {
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(
                f.code,
                ErrorCode::CannotOpen | ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt
            ) =>
        {
            RepoError::Unavailable(format!("{context}: {e}"))
        }
        _ => RepoError::Query(format!("{context}: {e}")),
    }
}

/// A unique violation: a UNIQUE index or a primary key.
pub fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if f.extended_code == ffi::SQLITE_CONSTRAINT_UNIQUE
            || f.extended_code == ffi::SQLITE_CONSTRAINT_PRIMARYKEY)
}

/// `.ctx("loading user")?` for `.map_err(|e| query_err("loading user", e))?`.
pub trait Context<T> {
    fn ctx(self, what: &str) -> Result<T>;
}

impl<T> Context<T> for rusqlite::Result<T> {
    fn ctx(self, what: &str) -> Result<T> {
        self.map_err(|e| query_err(what, e))
    }
}

//! Read-only diagnostic queries behind the admin database viewer (U17).
//!
//! The retired viewer had **no guard at all**: `GET /development/db` browsed
//! every table, including `sessions`, to any visitor who knew the URL, and
//! leaked every user's email along the way (REBUILD_SPEC.md 12.4). Guarding
//! the route is tt-web's job, through its `Admin` extractor. This module's job
//! is to make sure that even a guarded, honest admin cannot see a session
//! token, the offline-token signing key, or a plaintext email through it.
//!
//! Every statement below is a `SELECT`. There is no function here, and no
//! planned one, that writes.

use rusqlite::types::ValueRef;
use tt_repo::Result;
use tt_sql::Store;
use tt_sql::sql::Context;

use crate::SqliteRepo;

/// Never listed, and never queryable by name, however it is asked for: a
/// session id is a bearer credential good for the rest of its life, and
/// `token_key` is the secret that signs offline tokens (C9). Showing either
/// would recreate the exact leak this item exists to close.
pub const HIDDEN_TABLES: &[&str] = &["sessions", "token_key"];

/// Replaced with [`MASK`] wherever one of these appears, by column name: a
/// password hash is secret regardless of which table holds it, and a
/// plaintext email is exactly what the retired viewer leaked.
const MASKED_COLUMNS: &[&str] = &["email", "password_hash"];
const MASK: &str = "••••••";

const PAGE_SIZE: i64 = 50;

/// A table the viewer may show, with how many rows it currently holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticTable {
    pub name: String,
    pub row_count: i64,
}

/// One page of a table's rows, already masked -- callers never see a raw row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticRows {
    pub table: String,
    pub columns: Vec<String>,
    /// `None` is a SQL `NULL`, not a masked value.
    pub rows: Vec<Vec<Option<String>>>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

/// Every table the viewer may show, alphabetically, with its row count.
///
/// [`HIDDEN_TABLES`] never appears here, so there is no later step -- not a
/// crafted `table` parameter, not a table some future migration adds -- that
/// can surface one: [`rows`] only ever looks a name up in what this returned.
pub async fn tables(repo: &SqliteRepo) -> Result<Vec<DiagnosticTable>> {
    repo.run(list)
}

fn list(store: &Store) -> Result<Vec<DiagnosticTable>> {
    let names: Vec<String> = store.all(
        "SELECT name FROM sqlite_master WHERE type = 'table' \
         AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '\\_%' ESCAPE '\\' \
         ORDER BY name",
        [],
        |row| row.get(0),
        "listing tables",
    )?;

    let mut out = Vec::with_capacity(names.len());
    for name in names {
        if HIDDEN_TABLES.contains(&name.as_str()) {
            continue;
        }
        // `name` is only ever one `sqlite_master` itself just said exists,
        // never a caller's input, so building SQL from it here cannot inject
        // anything.
        let row_count: i64 = store
            .conn
            .query_row(&format!(r#"SELECT COUNT(*) FROM "{name}""#), [], |row| {
                row.get(0)
            })
            .ctx(&format!("counting {name}"))?;
        out.push(DiagnosticTable { name, row_count });
    }
    Ok(out)
}

/// A page of `table`'s rows, masked. `page` is zero-based.
///
/// `Ok(None)` for anything not in [`tables`] -- a hidden table, a typo, or not
/// a table at all -- rather than building a query from an unchecked name.
pub async fn rows(repo: &SqliteRepo, table: &str, page: i64) -> Result<Option<DiagnosticRows>> {
    repo.run(|store| {
        let Some(found) = list(store)?.into_iter().find(|t| t.name == table) else {
            return Ok(None);
        };
        let page = page.max(0);
        // `?page=` is the admin's to type: a huge one is past the end, not an
        // overflow.
        let offset = page.saturating_mul(PAGE_SIZE);

        // `table` is only used below once it has matched a name `list` itself
        // returned, so it carries no caller-chosen text into the query either.
        let what = format!("reading {table}");
        let mut statement = store
            .conn
            .prepare(&format!(
                r#"SELECT * FROM "{table}" LIMIT {PAGE_SIZE} OFFSET {offset}"#
            ))
            .ctx(&what)?;
        let columns: Vec<String> = statement
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let masked_rows = statement
            .query_map([], |row| {
                columns
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        let value = cell_to_string(row.get_ref(i)?);
                        Ok(if MASKED_COLUMNS.contains(&name.as_str()) {
                            value.map(|_| MASK.to_string())
                        } else {
                            value
                        })
                    })
                    .collect()
            })
            .and_then(|rows| rows.collect())
            .ctx(&what)?;

        Ok(Some(DiagnosticRows {
            table: found.name,
            columns,
            rows: masked_rows,
            total: found.row_count,
            page,
            page_size: PAGE_SIZE,
        }))
    })
}

/// One cell, by the type the value itself has.
///
/// SQLite is dynamically typed per value, not per column, so the column's
/// declared type is no guide: asking for an `i64` where a `REAL` is stored
/// would be a wrong number or an error, depending on the driver.
fn cell_to_string(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(n) => Some(n.to_string()),
        ValueRef::Real(x) => Some(x.to_string()),
        ValueRef::Text(text) => Some(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Blob(bytes) => Some(format!("<{} bytes>", bytes.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn migrated() -> SqliteRepo {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        crate::migrate::apply(&repo).await.expect("migrate");
        repo
    }

    async fn insert_user(pool: &SqliteRepo, email: &str, name: &str) {
        pool.with(|c| {
            c.execute(
                "INSERT INTO users (email, name, password_hash, created_at, updated_at) \
                 VALUES (?, ?, 'argon2-hash', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [email, name],
            )
        })
        .expect("insert user");
    }

    #[tokio::test]
    async fn sessions_and_the_token_key_never_appear_or_answer() {
        let pool = migrated().await;
        let names: Vec<String> = tables(&pool)
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        for hidden in HIDDEN_TABLES {
            assert!(
                !names.contains(&hidden.to_string()),
                "{hidden} must not be listed"
            );
        }
        assert!(
            names.contains(&"users".to_string()),
            "ordinary tables still show"
        );

        // Asking for a hidden table by name directly, rather than only
        // through the list, must be refused the same way -- this is the
        // check the retired viewer skipped entirely (REBUILD_SPEC.md 12.4).
        for hidden in HIDDEN_TABLES {
            assert!(rows(&pool, hidden, 0).await.unwrap().is_none(), "{hidden}");
        }
        assert!(rows(&pool, "not_a_real_table", 0).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn emails_and_password_hashes_are_masked_but_other_columns_are_not() {
        let pool = migrated().await;
        insert_user(&pool, "sam@example.com", "Sam").await;

        let page = rows(&pool, "users", 0)
            .await
            .unwrap()
            .expect("users is listed");
        let col = |name: &str| page.columns.iter().position(|c| c == name).unwrap();

        assert_eq!(page.rows[0][col("email")].as_deref(), Some(MASK));
        assert_eq!(page.rows[0][col("password_hash")].as_deref(), Some(MASK));
        assert_eq!(page.rows[0][col("name")].as_deref(), Some("Sam"));
    }

    #[tokio::test]
    async fn a_null_cell_is_none_not_a_mask_or_a_placeholder() {
        let pool = migrated().await;
        insert_user(&pool, "sam@example.com", "Sam").await;

        let page = rows(&pool, "users", 0).await.unwrap().unwrap();
        let col = |name: &str| page.columns.iter().position(|c| c == name).unwrap();
        assert_eq!(page.rows[0][col("team_number")], None);
    }

    #[tokio::test]
    async fn row_counts_match_and_a_page_holds_what_it_says() {
        let pool = migrated().await;
        for n in 1..=3 {
            insert_user(&pool, &format!("user{n}@example.com"), &format!("User {n}")).await;
        }

        let listed = tables(&pool).await.unwrap();
        let users = listed.iter().find(|t| t.name == "users").unwrap();
        assert_eq!(users.row_count, 3);

        let page = rows(&pool, "users", 0).await.unwrap().unwrap();
        assert_eq!(page.rows.len(), 3);
        assert_eq!(page.total, 3);
        assert_eq!(page.page, 0);
    }

    #[tokio::test]
    async fn a_page_past_any_end_is_empty_not_an_overflow() {
        let pool = migrated().await;
        insert_user(&pool, "sam@example.com", "Sam").await;

        let page = rows(&pool, "users", i64::MAX).await.unwrap().unwrap();
        assert!(page.rows.is_empty());
        assert_eq!(page.total, 1);
    }
}

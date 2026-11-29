//! Tests of `tt_sql`'s upstream queries, run through the server's repo on this
//! build's schema. The queries themselves are in `tt-sql`.

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use tt_repo::{NewUpstream, Repo, UPSTREAM_KEEP_PER_PATH};

    use crate::SqliteRepo;

    async fn repo() -> SqliteRepo {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        crate::migrate::apply(&repo).await.expect("migrate");
        repo
    }

    fn fetched(path: &str, body: &str) -> NewUpstream {
        NewUpstream {
            api: "tba".into(),
            path: path.into(),
            etag: Some("\"v1\"".into()),
            body: body.into(),
            fetched_at: Utc.with_ymd_and_hms(2026, 3, 14, 12, 0, 0).unwrap(),
            via: "pi".into(),
        }
    }

    #[tokio::test]
    async fn a_response_is_appended_once_and_read_back_whole() {
        let repo = repo().await;
        let first = repo
            .append_upstream(&fetched("/event/2026mslr/matches", "[1]"))
            .await
            .unwrap();
        assert!(first.is_some());
        assert_eq!(
            repo.append_upstream(&fetched("/event/2026mslr/matches", "[1]"))
                .await
                .unwrap(),
            None,
            "the same body again is not news"
        );
        let log = repo.upstream_since(0, 10).await.unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].entry, fetched("/event/2026mslr/matches", "[1]"));
    }

    #[tokio::test]
    async fn each_path_keeps_its_newest_few_and_seq_only_ever_grows() {
        let repo = repo().await;
        let mut last = 0;
        for n in 0..(UPSTREAM_KEEP_PER_PATH + 3) {
            let seq = repo
                .append_upstream(&fetched("/event/2026mslr/rankings", &format!("[{n}]")))
                .await
                .unwrap()
                .expect("new body");
            assert!(seq > last);
            last = seq;
        }
        repo.append_upstream(&fetched("/event/2026mslr/oprs", "{}"))
            .await
            .unwrap();

        let log = repo.upstream_since(0, 100).await.unwrap();
        let rankings: Vec<&str> = log
            .iter()
            .filter(|e| e.entry.path.ends_with("rankings"))
            .map(|e| e.entry.body.as_str())
            .collect();
        assert_eq!(rankings.len() as i64, UPSTREAM_KEEP_PER_PATH);
        assert_eq!(rankings.last(), Some(&"[7]"), "the newest is always kept");
        assert_eq!(log.last().unwrap().seq, last + 1, "never reused");

        let after = repo.upstream_since(last, 100).await.unwrap();
        assert_eq!(after.len(), 1, "a cursor sees only what came after it");
    }
}

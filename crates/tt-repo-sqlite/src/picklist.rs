//! Tests of `tt_sql`'s picklist queries, run through the server's repo on this
//! build's schema. The queries themselves are in `tt-sql`.

use crate::SqliteRepo;
use chrono::Utc;
use tt_core::picklist::{Entry, PickDoc, Tag};

#[cfg(test)]
mod tests {
    use super::*;
    use tt_core::picklist::Edit;
    use tt_core::records::Event;
    use tt_repo::Repo;

    const EVENT: &str = "2026mabil";

    async fn repo() -> SqliteRepo {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        crate::migrate::apply(&repo).await.expect("migrate");
        for key in [EVENT, "2026nhgrs"] {
            let event = Event {
                key: key.into(),
                name: key.into(),
                location: None,
                timezone: None,
                start_date: None,
                end_date: None,
                event_code: None,
                event_type: None,
                district_key: None,
                week: None,
            };
            repo.upsert_event(&event, Utc::now()).await.expect("event");
        }
        repo
    }

    /// Read, edit, and merge back, as the web layer does. The update, for
    /// merging again.
    async fn edit(repo: &SqliteRepo, owning_team: i32, edit: Edit) -> Vec<u8> {
        let state = repo
            .pick_list_doc(owning_team, EVENT, Utc::now())
            .await
            .expect("read");
        let update = PickDoc::load(&state)
            .unwrap()
            .apply(&edit, &[])
            .expect("edit")
            .expect("a change");
        repo.merge_pick_list(owning_team, EVENT, &update, Utc::now())
            .await
            .expect("write");
        update
    }

    fn add(team: i32) -> Edit {
        Edit::Add {
            team,
            record_id: format!("0191f7ac-0000-7000-8000-{team:012}"),
        }
    }

    fn order(list: &[Entry]) -> Vec<i32> {
        list.iter().map(|e| e.team_number).collect()
    }

    #[tokio::test]
    async fn a_list_reads_back_in_order_with_its_tags() {
        let repo = repo().await;
        for team in [254, 1678, 118] {
            edit(&repo, 10101, add(team)).await;
        }
        edit(&repo, 10101, Edit::Up { team: 118 }).await;
        edit(
            &repo,
            10101,
            Edit::Tag {
                team: 254,
                tag: Some(Tag::Green),
            },
        )
        .await;
        edit(
            &repo,
            10101,
            Edit::Cross {
                team: 1678,
                crossed: true,
            },
        )
        .await;
        edit(&repo, 10101, Edit::Remove { team: 254 }).await;

        let list = repo.pick_list(10101, EVENT).await.expect("read");
        assert_eq!(order(&list), [118, 1678]);
        assert_eq!(list[1].record_id, "0191f7ac-0000-7000-8000-000000001678");
        assert!(list[1].crossed);

        let positions: Vec<i64> = repo.with(|c| c.prepare("SELECT position FROM pick_list_entries WHERE owning_team = 10101 ORDER BY position")?.query_map([], |row| row.get(0))?.collect())
        .unwrap();
        assert_eq!(positions, [1, 2], "no gap where 254 was");
    }

    #[tokio::test]
    async fn two_changes_to_one_reading_both_land_and_twice_is_once() {
        let repo = repo().await;
        edit(&repo, 10101, add(254)).await;
        edit(&repo, 10101, add(1678)).await;

        // Two leads read the same list...
        let seen = repo.pick_list_doc(10101, EVENT, Utc::now()).await.unwrap();
        let up = PickDoc::load(&seen)
            .unwrap()
            .apply(&Edit::Up { team: 1678 }, &[])
            .unwrap()
            .unwrap();
        let tag = PickDoc::load(&seen)
            .unwrap()
            .apply(
                &Edit::Tag {
                    team: 254,
                    tag: Some(Tag::Blue),
                },
                &[],
            )
            .unwrap()
            .unwrap();
        // ...and both their changes are kept, whichever lands second.
        repo.merge_pick_list(10101, EVENT, &tag, Utc::now())
            .await
            .unwrap();
        let list = repo
            .merge_pick_list(10101, EVENT, &up, Utc::now())
            .await
            .unwrap();
        assert_eq!(order(&list), [1678, 254]);
        assert_eq!(list[1].tag, Some(Tag::Blue));
        assert_eq!(repo.pick_list(10101, EVENT).await.unwrap(), list);

        // A tablet resending what it already sent changes nothing.
        let again = repo
            .merge_pick_list(10101, EVENT, &up, Utc::now())
            .await
            .unwrap();
        assert_eq!(again, list);

        let bad = repo
            .merge_pick_list(10101, EVENT, b"garbage", Utc::now())
            .await;
        assert!(bad.is_err());
        assert_eq!(repo.pick_list(10101, EVENT).await.unwrap(), list);
    }

    #[tokio::test]
    async fn a_list_from_before_the_document_gets_one_from_its_rows() {
        let repo = repo().await;
        for (position, team) in [(1, 118), (2, 254)] {
            repo.with(|c| {
                c.execute(
                    "INSERT INTO pick_list_entries (client_record_id, owning_team, event_key, \
                     picked_team, color, crossed, position, created_at, updated_at) \
                 VALUES (?, 10101, ?, ?, 'red', 0, ?, '2026-03-01T00:00:00.000Z', \
                     '2026-03-01T00:00:00.000Z')",
                    (format!("old-{team}"), EVENT, team, position),
                )
            })
            .unwrap();
        }

        // Made once: reading twice gives the same document, not a second
        // copy of every team.
        let first = repo.pick_list_doc(10101, EVENT, Utc::now()).await.unwrap();
        let second = repo.pick_list_doc(10101, EVENT, Utc::now()).await.unwrap();
        assert_eq!(first, second);

        edit(&repo, 10101, Edit::Down { team: 118 }).await;
        let list = repo.pick_list(10101, EVENT).await.unwrap();
        assert_eq!(order(&list), [254, 118]);
        assert_eq!(list[0].record_id, "old-254");
        assert_eq!(list[0].tag, Some(Tag::Red));
    }

    #[tokio::test]
    async fn a_document_stored_in_the_old_format_is_made_again_from_its_rows() {
        // A database from before the document stopped being a yrs one: its
        // stored state no longer reads, and its rows are the same list.
        let repo = repo().await;
        edit(&repo, 10101, add(254)).await;
        edit(&repo, 10101, add(118)).await;
        repo.with(|c| {
            c.execute(
                "UPDATE pick_list_docs SET state = ?",
                (b"\x01\x03\xa7\x01 picks, as yrs wrote them".to_vec(),),
            )
        })
        .unwrap();

        let list = repo.pick_list(10101, EVENT).await.unwrap();
        assert_eq!(order(&list), [254, 118], "the rows never stopped reading");
        edit(&repo, 10101, Edit::Up { team: 118 }).await;
        let list = repo.pick_list(10101, EVENT).await.unwrap();
        assert_eq!(order(&list), [118, 254], "and the list takes changes again");
        let state = repo.pick_list_doc(10101, EVENT, Utc::now()).await.unwrap();
        assert_eq!(PickDoc::load(&state).unwrap().entries(), list);
    }

    #[tokio::test]
    async fn a_team_whose_record_id_changed_is_a_new_row() {
        let repo = repo().await;
        let seen = repo.pick_list_doc(10101, EVENT, Utc::now()).await.unwrap();
        // Two copies add 1678 with ids of their own.
        let ids: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|id| {
                PickDoc::load(&seen)
                    .unwrap()
                    .apply(
                        &Edit::Add {
                            team: 1678,
                            record_id: id.into(),
                        },
                        &[],
                    )
                    .unwrap()
                    .unwrap()
            })
            .collect();
        for update in &ids {
            repo.merge_pick_list(10101, EVENT, update, Utc::now())
                .await
                .unwrap();
        }
        let state = repo.pick_list_doc(10101, EVENT, Utc::now()).await.unwrap();
        let winner = PickDoc::load(&state).unwrap().entries();
        let rows = repo.pick_list(10101, EVENT).await.unwrap();
        assert_eq!(rows, winner, "one row, with the id that won");
    }

    #[tokio::test]
    async fn each_team_has_its_own_list_per_event() {
        let repo = repo().await;
        edit(&repo, 10101, add(254)).await;
        edit(&repo, 1678, add(118)).await;
        let other_event = repo.pick_list(10101, "2026nhgrs").await.unwrap();

        assert_eq!(order(&repo.pick_list(10101, EVENT).await.unwrap()), [254]);
        assert_eq!(order(&repo.pick_list(1678, EVENT).await.unwrap()), [118]);
        assert!(other_event.is_empty());
    }
}

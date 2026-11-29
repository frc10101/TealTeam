//! Tests of `tt_sql`'s assignments queries, run through the server's repo on this
//! build's schema. The queries themselves are in `tt-sql`.

use crate::SqliteRepo;
use tt_core::assignments::{Assignee, AssigneeKey, Assignment};
use tt_repo::NewAssignment;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tt_core::matches::CompLevel;
    use tt_core::records::{Event, MatchRecord, Team};
    use tt_core::user::Roles;
    use tt_repo::{NewUser, Repo};

    fn event(key: &str) -> Event {
        Event {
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
        }
    }

    /// Q1 at two events, with 254 on red at both; one scout and two tablets,
    /// one of them named.
    async fn repo() -> SqliteRepo {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        crate::migrate::apply(&repo).await.expect("migrate");
        let now = Utc::now();

        for key in ["2026mabil", "2026nhgrs"] {
            repo.upsert_event(&event(key), now).await.expect("event");
        }
        for number in [254, 1678] {
            repo.upsert_team(
                &Team {
                    number,
                    name: format!("Team {number}"),
                    nickname: None,
                    school: None,
                    city: None,
                    state: None,
                    country: None,
                    rookie_year: None,
                    website: None,
                },
                now,
            )
            .await
            .expect("team");
        }
        for event_key in ["2026mabil", "2026nhgrs"] {
            repo.upsert_match(
                &MatchRecord {
                    key: format!("{event_key}_qm1"),
                    event_key: event_key.into(),
                    comp_level: CompLevel::Qualification,
                    set_number: 1,
                    match_number: 1,
                    red: [Some(254), Some(1678)],
                    blue: [None, None],
                    red_score: None,
                    blue_score: None,
                    winner: None,
                    played: false,
                    scheduled_at: None,
                    actual_at: None,
                },
                now,
            )
            .await
            .expect("match");
        }
        repo.create_user(
            NewUser {
                email: "sam@example.com".into(),
                name: "Sam".into(),
                password_hash: "x".into(),
                team_number: Some(10101),
                roles: Roles::SCOUT,
            },
            now,
        )
        .await
        .expect("user");
        let named = repo
            .touch_device("0191f7ac-aaaa-7000-8000-000000000001", None, now)
            .await
            .expect("device");
        repo.rename_device(named.id, "Stands Left", now)
            .await
            .expect("rename");
        repo.touch_device("0191f7ad-bbbb-7000-8000-000000000002", None, now)
            .await
            .expect("device");
        repo
    }

    async fn assign(
        repo: &SqliteRepo,
        event_key: &str,
        team: i32,
        scouter: Option<i64>,
        device: Option<i64>,
    ) {
        let now = tt_sql::sql::to_sql(Utc::now());
        repo.with(|c| c.execute("INSERT INTO scout_assignments \
                 (match_key, team_number, event_key, scouter_id, device_id, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)", (format!("{event_key}_qm1"), team, event_key, scouter, device, &now, &now)))
        .expect("assign");
    }

    #[tokio::test]
    async fn assignees_come_back_named_whether_scouts_or_tablets() {
        let repo = repo().await;
        assign(&repo, "2026mabil", 254, Some(1), None).await;
        assign(&repo, "2026mabil", 1678, None, Some(1)).await;

        let found = repo.event_assignments("2026mabil").await.expect("list");
        assert_eq!(
            found,
            [
                Assignment {
                    match_key: "2026mabil_qm1".into(),
                    team_number: 254,
                    assignee: Assignee::Scout {
                        id: 1,
                        name: "Sam".into()
                    },
                },
                Assignment {
                    match_key: "2026mabil_qm1".into(),
                    team_number: 1678,
                    assignee: Assignee::Device {
                        id: 1,
                        name: "Stands Left".into()
                    },
                },
            ]
        );
    }

    #[tokio::test]
    async fn an_unnamed_tablet_reads_as_it_does_in_the_device_list() {
        let repo = repo().await;
        assign(&repo, "2026mabil", 254, None, Some(2)).await;

        let found = repo.event_assignments("2026mabil").await.expect("list");
        assert_eq!(found[0].assignee.name(), "Device 0191f7ad");
    }

    #[tokio::test]
    async fn a_row_naming_both_reports_the_scout() {
        let repo = repo().await;
        assign(&repo, "2026mabil", 254, Some(1), Some(1)).await;

        let found = repo.event_assignments("2026mabil").await.expect("list");
        assert_eq!(found[0].assignee.name(), "Sam");
    }

    fn new_assignment(event_key: &str, team_number: i32, assignee: AssigneeKey) -> NewAssignment {
        NewAssignment {
            match_key: format!("{event_key}_qm1"),
            event_key: event_key.into(),
            team_number,
            assignee,
        }
    }

    #[tokio::test]
    async fn setting_replaces_whoever_had_the_robot() {
        let repo = repo().await;
        let now = Utc::now();
        repo.set_assignments(
            &[new_assignment("2026mabil", 254, AssigneeKey::Scout(1))],
            1,
            now,
        )
        .await
        .expect("set");
        repo.set_assignments(
            &[new_assignment("2026mabil", 254, AssigneeKey::Device(1))],
            1,
            now,
        )
        .await
        .expect("replace");

        let found = repo.event_assignments("2026mabil").await.expect("list");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].assignee.key(), AssigneeKey::Device(1));
        let scouter: Option<i64> = repo
            .with(|c| {
                c.query_row("SELECT scouter_id FROM scout_assignments", [], |row| {
                    row.get(0)
                })
            })
            .expect("row");
        assert_eq!(
            scouter, None,
            "the scout is cleared, not left beside the tablet"
        );
    }

    #[tokio::test]
    async fn a_robot_no_roster_has_synced_can_be_assigned() {
        let repo = repo().await;
        repo.set_assignments(
            &[new_assignment("2026mabil", 9999, AssigneeKey::Scout(1))],
            1,
            Utc::now(),
        )
        .await
        .expect("a placeholder team satisfies the key");
        assert_eq!(
            repo.team(9999).await.expect("team").unwrap().name,
            "Team 9999"
        );
    }

    #[tokio::test]
    async fn a_batch_is_all_or_nothing() {
        let repo = repo().await;
        let result = repo
            .set_assignments(
                &[
                    new_assignment("2026mabil", 254, AssigneeKey::Scout(1)),
                    // No user 42: the foreign key fails, and 254 must not stick.
                    new_assignment("2026mabil", 1678, AssigneeKey::Scout(42)),
                ],
                1,
                Utc::now(),
            )
            .await;
        assert!(result.is_err());
        assert!(
            repo.event_assignments("2026mabil")
                .await
                .expect("list")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn clearing_takes_a_robot_a_match_or_an_event() {
        let repo = repo().await;
        let now = Utc::now();
        for event_key in ["2026mabil", "2026nhgrs"] {
            repo.set_assignments(
                &[
                    new_assignment(event_key, 254, AssigneeKey::Scout(1)),
                    new_assignment(event_key, 1678, AssigneeKey::Device(2)),
                ],
                1,
                now,
            )
            .await
            .expect("set");
        }

        repo.unassign("2026mabil_qm1", 254).await.expect("unassign");
        repo.unassign("2026mabil_qm1", 254)
            .await
            .expect("twice is fine");
        assert_eq!(repo.event_assignments("2026mabil").await.unwrap().len(), 1);

        let gone = repo
            .clear_assignments("2026mabil", Some("2026mabil_qm1"))
            .await
            .expect("clear match");
        assert_eq!(gone, 1);
        assert_eq!(
            repo.clear_assignments("2026nhgrs", None)
                .await
                .expect("clear event"),
            2
        );
        assert_eq!(repo.clear_assignments("2026nhgrs", None).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn only_the_asked_for_events_assignments_are_listed() {
        let repo = repo().await;
        assign(&repo, "2026mabil", 254, Some(1), None).await;
        assign(&repo, "2026nhgrs", 1678, Some(1), None).await;

        let found = repo.event_assignments("2026nhgrs").await.expect("list");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].match_key, "2026nhgrs_qm1");
        assert!(
            repo.event_assignments("2026none")
                .await
                .expect("list")
                .is_empty()
        );
    }
}

//! The pages a device keeps for reading away from the server.
//!
//! The drive and strategy team plug a phone in, open the app, and walk away
//! with the event on it. The service worker (`src/sw.js`) keeps the server's
//! own finished pages and shows them when the server is out of reach; there
//! is no second copy of the data and no second way of making a page.
//!
//! Two things live here:
//!
//! * [`SAVED_PATHS`]: which pages may be kept at all. Read-only ones. The
//!   worker is given this list, so a page not on it is never kept.
//! * [`list`], `GET /api/offline/pages?event=`: the addresses worth keeping
//!   for this person at this event, and a stamp that changes whenever the
//!   event's data does. `static/js/saved.js` compares the stamp with the one
//!   the device's copy was made at, and hands the list to the worker when
//!   they differ.
//!
//! **To let a new read-only page be read offline:** add its path to
//! [`SAVED_PATHS`], and its address to [`pages_for`]. A page whose content
//! depends on what the reader picks (Graph, Compare) must carry every
//! choice's numbers inside it and switch between them in the browser, since
//! a kept copy cannot ask the server.

use axum::Json;
use axum::extract::State;
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde_json::json;
use tt_rules::user::User;
use tt_storage::Repo;

use crate::auth::Auth;
use crate::events::{self, EventParam};
use crate::startup::AppState;

/// Paths whose pages a device may keep. Each is a `GET` page that changes
/// nothing; the role guard on its handler still decides who gets it, since
/// the worker fetches it as the signed-in person.
pub const SAVED_PATHS: &[&str] = &[
    "/",
    "/help",
    "/teams",
    "/notes",
    "/graph",
    "/drive-coach",
    "/pick-list",
    "/lead-scout/rankings",
    "/submission/mine",
    "/compare",
];

/// The addresses to keep for `user` at `event_key`, whose roster is `teams`.
/// Written the way the pages themselves link to each other, so a link in a
/// kept page finds its copy.
pub fn pages_for(user: &User, event_key: &str, teams: &[i32]) -> Vec<String> {
    let event = format!("?event={event_key}");
    let mut pages = vec![
        format!("/{event}"),
        format!("/help{event}"),
        format!("/teams{event}"),
        format!("/notes{event}"),
        format!("/graph{event}"),
        format!("/submission/mine{event}"),
        // Compare carries every team (`all=1`) and picks in the browser; one
        // copy for each window of matches it offers.
        format!("/compare{event}&all=1"),
        format!("/compare{event}&all=1&last=all"),
        format!("/compare{event}&all=1&last=5"),
        format!("/compare{event}&all=1&last=3"),
    ];
    if user.roles.can_coach() {
        pages.push(format!("/drive-coach{event}"));
    }
    if user.roles.can_pick() {
        pages.push(format!("/pick-list{event}"));
    }
    if user.roles.can_lead() {
        pages.push(format!("/lead-scout/rankings{event}"));
    }
    pages.extend(
        teams
            .iter()
            .map(|team| tt_templates::team_href(event_key, *team)),
    );
    pages
}

/// `GET /api/offline/pages?event=`: `{"stamp": "...", "pages": [...]}`.
///
/// The stamp is the event and the newest entry in each of the server's two
/// logs (what scouts and leads changed, and what FIRST and TBA sent), so it
/// moves when anything a page shows could have. With no event there is
/// nothing to keep: an empty list.
pub async fn list(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
) -> Response {
    let context = events::resolve(
        &*state.repo,
        user.team_number,
        requested.as_deref(),
        Utc::now(),
    )
    .await;
    let (stamp, pages) = match &context.selected {
        Some(event) => {
            let teams: Vec<i32> = state
                .repo
                .event_teams(&event.key)
                .await
                .unwrap_or_default()
                .iter()
                .map(|team| team.number)
                .collect();
            let (changes, upstream) = state.repo.log_heads().await.unwrap_or((0, 0));
            (
                format!("{}:{changes}-{upstream}", event.key),
                pages_for(&user, &event.key, &teams),
            )
        }
        None => ("none".to_string(), Vec::new()),
    };
    (
        [(CACHE_CONTROL, "private, no-store")],
        Json(json!({ "stamp": stamp, "pages": pages })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_rules::user::Roles;

    fn user(roles: Roles) -> User {
        User {
            id: 1,
            email: "sam@example.com".into(),
            name: "Sam".into(),
            team_number: Some(10101),
            roles,
        }
    }

    #[test]
    fn every_listed_page_is_one_the_worker_may_keep() {
        let everyone = Roles {
            is_admin: true,
            is_lead_scout: true,
            is_coach: true,
        };
        for page in pages_for(&user(everyone), "2026now", &[254, 1678]) {
            let path = page.split('?').next().unwrap();
            assert!(SAVED_PATHS.contains(&path), "{page}");
            assert!(page.contains("event=2026now"), "{page}");
        }
    }

    #[test]
    fn a_scout_keeps_every_team_but_no_page_they_could_not_open() {
        let pages = pages_for(&user(Roles::default()), "2026now", &[254, 1678]);
        assert!(pages.contains(&"/teams?event=2026now&team=254".to_string()));
        assert!(pages.contains(&"/teams?event=2026now&team=1678".to_string()));
        for guarded in ["/drive-coach", "/pick-list", "/lead-scout/rankings"] {
            assert!(!pages.iter().any(|p| p.starts_with(guarded)), "{guarded}");
        }
    }
}

//! The event a request is about (U2).
//!
//! # Why this is not a column on `sessions`
//!
//! The retired implementation stored the chosen event in `sessions.selected_event_id`.
//! That single row is shared by every tab a person has open, so opening two
//! events side by side silently changed both; a bookmarked page came back
//! showing whatever event was last chosen on another device; and nothing about
//! the URL described what the page was actually showing, which makes it
//! impossible to serve from a cache or a service worker later
//! (REBUILD_SPEC.md 12.12).
//!
//! So the event lives in the query string. Every link carries it, two tabs
//! disagree happily, and a URL means the same thing tomorrow.
//!
//! When the URL says nothing, the server picks a sensible default and the page's
//! own links then spell it out — so the very first click makes the choice
//! explicit rather than leaving it implied.

use axum::extract::{FromRequestParts, OptionalFromRequestParts, Query};
use axum::http::request::Parts;
use chrono::NaiveDate;
use std::collections::BTreeMap;
use std::convert::Infallible;
use tt_core::records::Event;
use tt_repo::Repo;
use tt_templates::{EventChoice, EventGroup};

use crate::startup::AppState;

/// Which event a page is about, and what else the person could switch to.
#[derive(Debug, Clone, Default)]
pub struct EventScope {
    /// The resolved event, if the database holds any at all.
    pub selected: Option<Event>,
    /// Every event, newest season first — the switcher's contents.
    pub all: Vec<Event>,
    /// What the URL asked for, if anything.
    pub requested: Option<String>,
    /// The URL named an event that is not in the database. Worth saying out
    /// loud: silently showing a different event is how somebody scouts the wrong
    /// competition for an hour.
    pub unknown: bool,
}

impl EventScope {
    /// Resolve a requested key against the events on hand.
    ///
    /// Pure, so the defaulting rules are testable without a database.
    pub fn resolve(all: Vec<Event>, requested: Option<&str>, today: NaiveDate) -> Self {
        let requested = requested
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_string);

        if let Some(key) = requested.as_deref() {
            if let Some(found) = all.iter().find(|e| e.key == key).cloned() {
                return Self {
                    selected: Some(found),
                    all,
                    requested,
                    unknown: false,
                };
            }
            // Asked for something that is not here. Fall through to a default,
            // but remember to say so.
            let selected = default_event(&all, today);
            return Self {
                selected,
                all,
                requested,
                unknown: true,
            };
        }

        Self {
            selected: default_event(&all, today),
            all,
            requested: None,
            unknown: false,
        }
    }

    pub fn key(&self) -> &str {
        self.selected.as_ref().map_or("", |e| e.key.as_str())
    }

    /// The season the page should be interpreted under, from the event in scope.
    pub fn season(&self) -> Option<i32> {
        self.selected.as_ref().and_then(Event::season)
    }

    /// The switcher's contents, grouped by season, newest first.
    pub fn groups(&self) -> Vec<EventGroup> {
        let selected = self.key().to_string();

        // BTreeMap for a stable order; reversed below so the current season leads.
        let mut by_season: BTreeMap<i32, Vec<EventChoice>> = BTreeMap::new();
        for event in &self.all {
            by_season
                .entry(event.season().unwrap_or_default())
                .or_default()
                .push(EventChoice {
                    key: event.key.clone(),
                    label: event.name.clone(),
                    selected: event.key == selected,
                });
        }

        by_season
            .into_iter()
            .rev()
            .map(|(season, events)| EventGroup {
                season: if season > 0 {
                    season.to_string()
                } else {
                    "Other".to_string()
                },
                events,
            })
            .collect()
    }
}

/// Pick an event when the URL did not name one.
///
/// What a person almost always wants, in order: the competition happening today,
/// the one coming up, or the one just finished.
fn default_event(all: &[Event], today: NaiveDate) -> Option<Event> {
    all.iter()
        .find(|e| e.is_active_on(today))
        .or_else(|| {
            all.iter()
                .filter(|e| e.start_date.is_some_and(|d| d > today))
                .min_by_key(|e| e.start_date)
        })
        .or_else(|| {
            all.iter()
                .filter(|e| e.start_date.is_some_and(|d| d <= today))
                .max_by_key(|e| e.start_date)
        })
        .or_else(|| all.first())
        .cloned()
}

#[derive(serde::Deserialize)]
struct EventQuery {
    #[serde(default)]
    event: Option<String>,
}

impl FromRequestParts<AppState> for EventScope {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let requested = Query::<EventQuery>::try_from_uri(&parts.uri)
            .ok()
            .and_then(|q| q.0.event);

        // A dead database means no events, not a failed request: the page still
        // renders and the switcher is simply empty (F5).
        let all = state.repo.list_events().await.unwrap_or_else(|e| {
            tracing::warn!("listing events for scope: {e}");
            Vec::new()
        });

        Ok(Self::resolve(
            all,
            requested.as_deref(),
            chrono::Utc::now().date_naive(),
        ))
    }
}

impl OptionalFromRequestParts<AppState> for EventScope {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Option<Self>, Self::Rejection> {
        <Self as FromRequestParts<AppState>>::from_request_parts(parts, state)
            .await
            .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, d).unwrap()
    }

    fn event(key: &str, start: Option<u32>, end: Option<u32>) -> Event {
        Event {
            key: key.into(),
            name: format!("Event {key}"),
            location: None,
            timezone: None,
            start_date: start.map(day),
            end_date: end.map(day),
            event_code: None,
            event_type: None,
            district_key: None,
            week: None,
            parent_event_key: None,
            division_code: None,
        }
    }

    fn events() -> Vec<Event> {
        vec![
            event("2026past", Some(1), Some(4)),
            event("2026now", Some(12), Some(15)),
            event("2026soon", Some(20), Some(23)),
        ]
    }

    #[test]
    fn an_explicit_event_in_the_url_wins() {
        let scope = EventScope::resolve(events(), Some("2026past"), day(13));
        assert_eq!(scope.key(), "2026past");
        assert!(!scope.unknown);
    }

    #[test]
    fn with_no_request_the_event_happening_today_is_chosen() {
        let scope = EventScope::resolve(events(), None, day(13));
        assert_eq!(scope.key(), "2026now");
    }

    #[test]
    fn between_events_the_next_one_is_chosen() {
        let scope = EventScope::resolve(events(), Some(""), day(17));
        assert_eq!(scope.key(), "2026soon");
    }

    #[test]
    fn after_the_last_event_the_most_recent_is_chosen() {
        // Every event has now happened. The one that matters is the one that just
        // finished -- specifically the most recent, not the first in the list.
        let scope = EventScope::resolve(events(), None, day(30));
        assert_eq!(scope.key(), "2026soon");
    }

    #[test]
    fn an_unknown_event_key_is_reported_rather_than_silently_swapped() {
        // Silently showing a different event is how somebody scouts the wrong
        // competition for an hour without noticing.
        let scope = EventScope::resolve(events(), Some("2026nope"), day(13));
        assert!(scope.unknown);
        assert_eq!(scope.requested.as_deref(), Some("2026nope"));
        // It still falls back to something usable.
        assert_eq!(scope.key(), "2026now");
    }

    #[test]
    fn an_empty_database_resolves_to_nothing_without_failing() {
        let scope = EventScope::resolve(Vec::new(), Some("2026mabil"), day(13));
        assert!(scope.selected.is_none());
        assert_eq!(scope.key(), "");
        assert!(scope.all.is_empty());
        assert!(scope.groups().is_empty());
    }

    #[test]
    fn events_with_no_dates_are_still_reachable() {
        let undated = vec![event("2026undated", None, None)];
        let scope = EventScope::resolve(undated, None, day(13));
        assert_eq!(scope.key(), "2026undated");
    }

    #[test]
    fn the_switcher_groups_by_season_newest_first() {
        let mut all = events();
        all.push(event("2025old", Some(5), Some(8)));
        let scope = EventScope::resolve(all, Some("2026now"), day(13));

        let groups = scope.groups();
        assert_eq!(
            groups.iter().map(|g| g.season.as_str()).collect::<Vec<_>>(),
            vec!["2026", "2025"]
        );
        assert_eq!(groups[0].events.len(), 3);
        assert_eq!(groups[1].events.len(), 1);
        assert!(
            groups[0]
                .events
                .iter()
                .any(|c| c.key == "2026now" && c.selected)
        );
    }

    #[test]
    fn a_key_with_no_readable_season_still_appears_in_the_switcher() {
        // Better a group called "Other" than an event nobody can reach.
        let scope = EventScope::resolve(vec![event("offseason", None, None)], None, day(13));
        let groups = scope.groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].season, "Other");
    }

    #[test]
    fn the_season_of_a_page_comes_from_the_event_in_scope() {
        let scope = EventScope::resolve(events(), Some("2026now"), day(13));
        assert_eq!(scope.season(), Some(2026));
        assert_eq!(EventScope::default().season(), None);
    }
}

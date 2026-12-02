//! `GET /api/sync/stream` (S8): what scouts and leads write, pushed to open
//! pages as server-sent events for as long as the connection lasts.
//!
//! Two logs, two cursors. `changes` is the venue log: what scouts and leads
//! wrote, written by triggers so deletions are in it too. `upstream` is S1's
//! log of FIRST and TBA responses. Every event carries both cursors as its
//! id, so a page that reconnects picks up where it left off.
//!
//! Changes are served only once they are [`LAG`] old. A change still being
//! committed has its `seq` already, and a client that read past it would never
//! see it; waiting two seconds costs nothing a person would notice.
//!
//! What a viewer may see is decided per change in [`visible`], the one place
//! S3's subscription scope will go.
//!
//! **Schema handshake (S11).** A client says which schema it was built for
//! with `?schema=<n>`, the newest migration it knows. The change log's rows
//! are shaped by the schema, so a client on another one is refused with 409
//! and told which side is behind, rather than fed rows it will misread: an
//! older client must reload into the new version, and a newer one has met a
//! Pi running an old build, which the lead scout needs to hear about. The 409
//! says the server's schema and build.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use chrono::{TimeDelta, Utc};
use futures_util::stream;
use serde_json::{Value as JsonValue, json};
use tracing::warn;
use tt_model::notes::{self, Notes};
use tt_model::season::{Payload, SeasonSchema};
use tt_model::user::User;
use tt_storage::{Change, Repo};

use crate::auth::Auth;
use crate::startup::AppState;

/// How old a change must be before it is served.
pub const LAG: TimeDelta = TimeDelta::seconds(2);
/// Most changes read from the log at a time. Small rows; a whole event is a few thousand.
pub const CHANGES_PER_PULL: i64 = 500;
/// Most upstream responses read at a time. These are whole API bodies.
pub const UPSTREAM_PER_PULL: i64 = 20;

/// The 409 for a client that said it was built for another schema (S11), or
/// nothing when it matches or did not say.
pub(crate) fn schema_mismatch(
    state: &AppState,
    query: &HashMap<String, String>,
) -> Option<Response> {
    let client = query.get("schema")?.parse::<i64>().ok()?;
    let server = crate::shell::page_version(state);
    (client != server.schema).then(|| {
        (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "schema mismatch",
                "client_schema": client,
                "server_schema": server.schema,
                "server_build": server.build,
                // What the client should do about it.
                "action": if client < server.schema { "reload" } else { "server-behind" },
            })),
        )
            .into_response()
    })
}
/// What a client subscribed to (S3): the events it asked for, as
/// `?event=2026mslr` (repeated, or comma-separated). None asked for is every
/// event. The team is never the client's to choose: it is the signed-in
/// viewer's, and [`visible`] applies it whatever the scope says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    pub events: Option<Vec<String>>,
}

impl Scope {
    pub fn from_query(raw: Option<&str>) -> Self {
        let events: Vec<String> = raw
            .unwrap_or_default()
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .filter(|(k, _)| *k == "event")
            .flat_map(|(_, v)| v.split(','))
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
            .collect();
        Self {
            events: (!events.is_empty()).then_some(events),
        }
    }

    pub fn has_event(&self, event_key: &str) -> bool {
        self.events
            .as_ref()
            .is_none_or(|events| events.iter().any(|e| e == event_key))
    }

    /// An upstream response's path, in scope? TBA's per-event paths
    /// (`/event/2026mslr/...`) carry their event; anything else -- season
    /// lists, FIRST's rosters by FIRST code -- is small and goes to everyone.
    pub fn has_upstream(&self, path: &str) -> bool {
        match path
            .strip_prefix("/event/")
            .and_then(|rest| rest.split('/').next())
        {
            Some(event_key) => self.has_event(event_key),
            None => true,
        }
    }
}

/// What `viewer` may see of `change`, or nothing.
///
/// First the client's [`Scope`]: a change for an event it did not subscribe
/// to is not sent. Then two rules that hold whatever the scope: a team-scoped
/// change (a pick list) goes to that team only, and an observation's notes go
/// only to the team that wrote them (U13). Everything else is public.
pub fn visible(
    schema: &SeasonSchema,
    viewer: &User,
    scope: &Scope,
    change: Change,
) -> Option<JsonValue> {
    if change
        .event_key
        .as_deref()
        .is_some_and(|event| !scope.has_event(event))
    {
        return None;
    }
    if change
        .team_scope
        .is_some_and(|team| viewer.team_number != Some(team))
    {
        return None;
    }

    let mut row: Option<JsonValue> = change
        .payload
        .as_deref()
        .map(|raw| serde_json::from_str(raw).unwrap_or_else(|_| json!({})));
    if change.entity == "observation"
        && let Some(JsonValue::Object(fields)) = row.as_mut()
    {
        let writer = fields
            .get("submitting_team")
            .and_then(JsonValue::as_i64)
            .and_then(|t| i32::try_from(t).ok());
        if !Notes::for_viewer(viewer.team_number, writer).shown() {
            // Unreadable answers are sent as none: never fail open.
            let mut answers: Payload = fields
                .get("payload")
                .cloned()
                .and_then(|p| serde_json::from_value(p).ok())
                .unwrap_or_default();
            notes::redact(schema, &mut answers);
            fields.insert(
                "payload".into(),
                serde_json::to_value(answers).unwrap_or_else(|_| json!({})),
            );
        }
    }

    Some(json!({
        "seq": change.seq,
        "entity": change.entity,
        "entity_pk": change.entity_pk,
        "op": change.op,
        "row": row,
        "event_key": change.event_key,
        "at": change.created_at,
    }))
}

// ── Fan-out (S8) ────────────────────────────────────────────────────────────

/// How often an open stream looks for new rows. Changes wait [`LAG`] anyway,
/// so a second more is not noticed, and a query a second per tablet is
/// nothing to SQLite.
pub const STREAM_POLL: Duration = Duration::from_secs(1);
/// A comment line this often, so phones and proxies keep an idle stream open.
pub const HEARTBEAT: Duration = Duration::from_secs(15);
/// Most streams open at once. A team's tablets and laptops are a few dozen;
/// past this a stream is refused with a 503 and the page tries again later.
pub const MAX_STREAMS: usize = 64;

static OPEN_STREAMS: AtomicUsize = AtomicUsize::new(0);

/// One of the [`MAX_STREAMS`], held for as long as its stream lives.
pub struct Slot(&'static AtomicUsize);

impl Slot {
    pub fn acquire(open: &'static AtomicUsize, max: usize) -> Option<Self> {
        open.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < max).then_some(n + 1)
        })
        .ok()
        .map(|_| Self(open))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The live stream from this moment on, for a page to open (S9): it wants
/// what happens next, not the history. `None` without storage.
pub async fn stream_href(state: &AppState, event_key: &str) -> Option<String> {
    let (changes, upstream) = state.repo.log_heads().await.ok()?;
    Some(format!(
        "/api/sync/stream?changes={changes}&upstream={upstream}&event={event_key}"
    ))
}

/// Both cursors, as one event id: `"<changes>-<upstream>"`. What a browser
/// sends back as `Last-Event-ID` when it reconnects.
pub fn event_id(changes: i64, upstream: i64) -> String {
    format!("{changes}-{upstream}")
}

/// The cursors from a `Last-Event-ID`; `None` for anything else.
pub fn parse_event_id(raw: &str) -> Option<(i64, i64)> {
    let (changes, upstream) = raw.trim().split_once('-')?;
    Some((
        changes.parse::<i64>().ok()?.max(0),
        upstream.parse::<i64>().ok()?.max(0),
    ))
}

/// `GET /api/sync/stream`: the change and upstream logs, pushed.
///
/// Resumes from `Last-Event-ID` (a browser's reconnect), else from
/// `?changes=&upstream=` (a client's saved cursors), else from the start.
/// Event types, each with the cursors as its id:
///
/// - `change`: one row of the venue stream, as [`visible`] shows it.
/// - `upstream`: one FIRST or TBA response.
/// - `cursor`: only an id. Rows went by that this viewer may not see; saves
///   a reconnect reading them again.
///
/// Later types join these on the same channel: assignment pushes (S9) and
/// chat (X2). A client listens for the types it knows, and `EventSource`
/// ignores the rest. Over [`MAX_STREAMS`] the answer is a 503 with
/// `Retry-After`. With `?schema=` not the server's, a 409 from
/// [`schema_mismatch`] (S11).
pub async fn stream(
    State(state): State<AppState>,
    Auth(viewer): Auth,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    // Before a slot is taken. A 409 also stops an EventSource for good,
    // where a stream that ended would have it reconnect over and over; the
    // 409's body says why.
    if let Some(refused) = schema_mismatch(&state, &query) {
        return refused;
    }
    let Some(slot) = Slot::acquire(&OPEN_STREAMS, MAX_STREAMS) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "30")],
            Json(json!({
                "error": "too many live connections; try again in 30 seconds",
            })),
        )
            .into_response();
    };

    let from_query = |name: &str| {
        query
            .get(name)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
            .max(0)
    };
    let (changes, upstream) = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(parse_event_id)
        .unwrap_or_else(|| (from_query("changes"), from_query("upstream")));

    let tail = Tail {
        state,
        viewer,
        scope: Scope::from_query(uri.query()),
        changes,
        upstream,
        pending: VecDeque::new(),
        first: true,
        _slot: slot,
    };
    let events = stream::unfold(tail, |mut tail| async move {
        loop {
            if let Some(event) = tail.pending.pop_front() {
                return Some((Ok::<_, Infallible>(event), tail));
            }
            if !tail.first {
                tokio::time::sleep(STREAM_POLL).await;
            }
            tail.first = false;
            tail.fill().await;
        }
    });
    Sse::new(events)
        .keep_alive(KeepAlive::new().interval(HEARTBEAT))
        .into_response()
}

/// One open stream: whose it is, how far it has got, and what is ready to send.
struct Tail {
    state: AppState,
    viewer: User,
    scope: Scope,
    changes: i64,
    upstream: i64,
    pending: VecDeque<Event>,
    first: bool,
    _slot: Slot,
}

impl Tail {
    /// Queue whatever is new since the cursors. A storage error sends nothing
    /// and is tried again next time round.
    async fn fill(&mut self) {
        match self
            .state
            .repo
            .changes_since(self.changes, CHANGES_PER_PULL, Utc::now() - LAG)
            .await
        {
            Ok(rows) => {
                let mut unsent = false;
                for change in rows {
                    self.changes = change.seq;
                    match visible(&self.state.season, &self.viewer, &self.scope, change) {
                        Some(row) => {
                            unsent = false;
                            self.push("change", &row);
                        }
                        None => unsent = true,
                    }
                }
                if unsent {
                    self.push("cursor", &json!({}));
                }
            }
            Err(e) => warn!("sync stream: {e}"),
        }
        match self
            .state
            .repo
            .upstream_since(self.upstream, UPSTREAM_PER_PULL)
            .await
        {
            Ok(rows) => {
                let mut unsent = false;
                for u in rows {
                    self.upstream = u.seq;
                    if !self.scope.has_upstream(&u.entry.path) {
                        unsent = true;
                        continue;
                    }
                    unsent = false;
                    self.push(
                        "upstream",
                        &json!({
                            "seq": u.seq,
                            "api": u.entry.api,
                            "path": u.entry.path,
                            "etag": u.entry.etag,
                            "body": u.entry.body,
                            "fetched_at": u.entry.fetched_at,
                        }),
                    );
                }
                if unsent {
                    self.push("cursor", &json!({}));
                }
            }
            Err(e) => warn!("sync stream: {e}"),
        }
    }

    fn push(&mut self, kind: &str, data: &JsonValue) {
        let event = Event::default()
            .event(kind)
            .id(event_id(self.changes, self.upstream))
            .data(data.to_string());
        self.pending.push_back(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_is_the_events_asked_for_and_none_is_every_event() {
        let all = Scope::from_query(Some("changes=4"));
        assert_eq!(all, Scope::default());
        assert!(all.has_upstream("/event/2026mslr/matches"));

        let two = Scope::from_query(Some("event=2026MSLR&changes=4&event=2026lake,2026x"));
        assert_eq!(
            two.events.as_deref(),
            Some(&["2026mslr".to_string(), "2026lake".into(), "2026x".into()][..])
        );
        assert!(two.has_upstream("/event/2026lake/rankings"));
        assert!(!two.has_upstream("/event/2026mil/rankings"));
        assert!(
            two.has_upstream("/events/2026"),
            "season lists go to everyone"
        );
        assert!(two.has_upstream("/2026/teams?eventCode=MILSTEIN"));
    }

    #[test]
    fn an_event_id_carries_both_cursors_and_junk_is_ignored() {
        assert_eq!(event_id(42, 7), "42-7");
        assert_eq!(parse_event_id(" 42-7 "), Some((42, 7)));
        assert_eq!(parse_event_id("-5-3"), None);
        assert_eq!(parse_event_id("42"), None);
        assert_eq!(parse_event_id("a-b"), None);
    }

    #[test]
    fn streams_past_the_cap_are_refused_and_a_closed_one_frees_its_slot() {
        static OPEN: AtomicUsize = AtomicUsize::new(0);
        let first = Slot::acquire(&OPEN, 2).expect("one");
        let _second = Slot::acquire(&OPEN, 2).expect("two");
        assert!(Slot::acquire(&OPEN, 2).is_none(), "full");
        drop(first);
        assert!(Slot::acquire(&OPEN, 2).is_some(), "freed on close");
    }

    fn change(entity: &str, op: &str, team_scope: Option<i32>) -> Change {
        Change {
            seq: 7,
            entity: entity.into(),
            entity_pk: "pk-1".into(),
            op: op.into(),
            payload: (op == "upsert").then(|| r#"{"picked_team":254}"#.to_string()),
            event_key: Some("2026now".into()),
            team_scope,
            created_at: Utc::now(),
        }
    }

    fn viewer(team: Option<i32>) -> User {
        User {
            id: 1,
            email: "a@example.com".into(),
            name: "A".into(),
            team_number: team,
            roles: tt_model::user::Roles::SCOUT,
        }
    }

    #[test]
    fn a_team_s_pick_list_goes_to_that_team_only() {
        let season = tt_model::season::fixture_season().unwrap();
        let make = || change("pick_list_entry", "upsert", Some(10101));
        let scope = Scope::default();
        let own = visible(&season, &viewer(Some(10101)), &scope, make()).expect("own team");
        assert_eq!(own["row"]["picked_team"], 254);
        assert!(visible(&season, &viewer(Some(254)), &scope, make()).is_none());
        assert!(visible(&season, &viewer(None), &scope, make()).is_none());
    }

    #[test]
    fn a_change_for_an_event_not_asked_for_is_not_sent() {
        let season = tt_model::season::fixture_season().unwrap();
        let make = || change("assignment", "upsert", None);
        let who = viewer(Some(10101));
        let other = Scope::from_query(Some("event=2026else"));
        assert!(visible(&season, &who, &other, make()).is_none());
        let same = Scope::from_query(Some("event=2026now"));
        assert!(visible(&season, &who, &same, make()).is_some());
        assert!(visible(&season, &who, &Scope::default(), make()).is_some());
    }

    #[test]
    fn a_deletion_is_sent_with_no_row() {
        let season = tt_model::season::fixture_season().unwrap();
        let gone = change("assignment", "delete", None);
        let v = visible(&season, &viewer(Some(10101)), &Scope::default(), gone).expect("sent");
        assert_eq!(v["op"], "delete");
        assert_eq!(v["entity_pk"], "pk-1");
        assert!(v["row"].is_null());
    }
}

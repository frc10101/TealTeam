//! The Unpoly glue contracts (U8) and dual-mode responses (U9).
//!
//! Unpoly fetches ordinary URLs and swaps a named fragment of the reply into the
//! page. That means every route here is a real route: it answers a full page to a
//! browser and the same content to Unpoly, and the app keeps working when the
//! script fails to load — which on an event LAN it eventually will.
//!
//! Three contracts carry over from the retired implementation, re-created here
//! deliberately rather than by accident:
//!
//! * **`tt:navigate` via `X-Up-Events`.** The server answers "go here" instead of
//!   rendering the destination. The event switcher uses it: one endpoint changes
//!   the event from any page, and the server never has to know how that page
//!   renders.
//! * **`[tt-src]` polling regions.** An element names a URL and an interval and
//!   refreshes itself. The counts on the event page change all afternoon; the
//!   retired code re-rendered the whole page to follow them.
//! * **`[tt-change]` select-driven render.** Changing a `<select>` re-renders one
//!   target. Choosing a match reloads six robots, not the document.
//!
//! The matching client half is `static/js/glue.js`, which is forty lines.

use axum::http::header::{HeaderName, HeaderValue};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use std::convert::Infallible;

/// Set by Unpoly on every request it makes.
const UP_VERSION: &str = "x-up-version";
/// Events the client should emit on receiving the reply.
const UP_EVENTS: &str = "x-up-events";

/// What Unpoly said about this request, if anything.
///
/// Absent means a plain browser navigation — or Unpoly failing to load, which is
/// the case this type exists to keep working.
#[derive(Debug, Clone, Default)]
pub struct Unpoly {
    pub version: Option<String>,
}

impl Unpoly {
    /// Whether the caller wants a fragment rather than a whole document.
    pub fn is_fragment(&self) -> bool {
        self.version.is_some()
    }

    /// Answer a fragment to Unpoly and a full page to everyone else (U9).
    ///
    /// Both arguments are rendered lazily, so the full page's extra queries do
    /// not run for a fragment request.
    pub fn respond(
        &self,
        fragment: impl FnOnce() -> Response,
        page: impl FnOnce() -> Response,
    ) -> Response {
        if self.is_fragment() {
            fragment()
        } else {
            page()
        }
    }

    /// Tell the client to navigate, or redirect it if it cannot hear events.
    ///
    /// The `tt:navigate` contract. Unpoly gets a 204 and an event, so the current
    /// page decides what to do with it; a plain browser gets an ordinary 303 and
    /// never knows the difference.
    pub fn navigate_to(&self, url: &str) -> Response {
        if !self.is_fragment() {
            return Redirect::to(url).into_response();
        }

        match navigate_event_header(url) {
            Some(header) => (StatusCode::NO_CONTENT, [header]).into_response(),
            // A URL that will not fit in a header is a bug, but falling back to a
            // redirect keeps the person moving.
            None => Redirect::to(url).into_response(),
        }
    }
}

/// Build the `X-Up-Events` header carrying one `tt:navigate`.
fn navigate_event_header(url: &str) -> Option<(HeaderName, HeaderValue)> {
    let payload = serde_json::json!([{ "type": "tt:navigate", "url": url }]);
    let value = HeaderValue::from_str(&payload.to_string()).ok()?;
    Some((HeaderName::from_static(UP_EVENTS), value))
}

impl<S: Sync> axum::extract::FromRequestParts<S> for Unpoly {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let get = |name: &str| {
            parts
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        Ok(Self {
            version: get(UP_VERSION),
        })
    }
}

/// Render an HTML fragment with no caching.
///
/// Polling regions and select-driven renders must not be served from the bfcache
/// or a proxy: a stale match count is worse than a slow one.
pub fn fragment(body: String) -> Response {
    (
        [(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, must-revalidate"),
        )],
        axum::response::Html(body),
    )
        .into_response()
}

/// Reduce a caller-supplied return path to something safe to redirect to.
///
/// Only a same-origin absolute path survives. Anything else becomes `/`, because
/// a "come back here afterwards" parameter is an open redirect waiting to happen
/// and this one is reachable without signing in.
pub fn safe_return_path(raw: &str) -> String {
    let path = raw.trim();

    // Must be rooted, must not be protocol-relative ("//evil.example"), and must
    // not smuggle a scheme or a backslash past a lenient URL parser.
    let acceptable = path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.contains("://")
        && path.len() <= 512;

    if acceptable {
        path.to_string()
    } else {
        "/".to_string()
    }
}

/// Append or replace `?event=` on a path, preserving everything else.
///
/// The event switcher's whole job: take the page somebody is on and point it at
/// a different event without disturbing the rest of the URL.
pub fn with_event(path: &str, event_key: &str) -> String {
    let (base, query) = match path.split_once('?') {
        Some((b, q)) => (b, q),
        None => (path, ""),
    };

    let mut parts: Vec<String> = query
        .split('&')
        .filter(|p| !p.is_empty() && !p.starts_with("event="))
        .map(str::to_string)
        .collect();

    if !event_key.is_empty() {
        parts.push(format!("event={event_key}"));
    }

    if parts.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", parts.join("&"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up() -> Unpoly {
        Unpoly {
            version: Some("3.10.2".into()),
        }
    }

    #[test]
    fn a_request_without_the_version_header_is_a_plain_browser() {
        assert!(!Unpoly::default().is_fragment());
        assert!(up().is_fragment());
    }

    #[test]
    fn dual_mode_picks_the_fragment_only_for_unpoly() {
        let choose = |u: &Unpoly| {
            u.respond(
                || "fragment".into_response(),
                || "whole page".into_response(),
            )
            .status()
        };
        // Both render; what matters is which closure ran, checked below.
        assert_eq!(choose(&up()), StatusCode::OK);
        assert_eq!(choose(&Unpoly::default()), StatusCode::OK);

        let mut ran = String::new();
        up().respond(
            || {
                ran.push_str("fragment");
                StatusCode::OK.into_response()
            },
            || unreachable!("the page closure must not run for a fragment request"),
        );
        assert_eq!(ran, "fragment");

        let mut ran = String::new();
        Unpoly::default().respond(
            || unreachable!("the fragment closure must not run for a browser"),
            || {
                ran.push_str("page");
                StatusCode::OK.into_response()
            },
        );
        assert_eq!(ran, "page");
    }

    #[test]
    fn navigation_is_an_event_for_unpoly_and_a_redirect_for_a_browser() {
        let response = up().navigate_to("/event?event=2026mabil");
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let header = response
            .headers()
            .get(UP_EVENTS)
            .expect("X-Up-Events")
            .to_str()
            .expect("ascii");
        assert!(header.contains("tt:navigate"));
        assert!(header.contains("/event?event=2026mabil"));

        // Without Unpoly the same call is an ordinary redirect, which is what
        // keeps the switcher working when the script does not load.
        let plain = Unpoly::default().navigate_to("/event?event=2026mabil");
        assert_eq!(plain.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            plain.headers().get(header::LOCATION).unwrap(),
            "/event?event=2026mabil"
        );
    }

    #[test]
    fn fragments_are_not_cached() {
        let response = fragment("<p>hello</p>".into());
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store, must-revalidate"
        );
    }

    #[test]
    fn a_return_path_may_only_be_a_local_path() {
        assert_eq!(
            safe_return_path("/event?event=2026mabil"),
            "/event?event=2026mabil"
        );
        assert_eq!(safe_return_path("/"), "/");
        // The ways this parameter turns into an open redirect.
        assert_eq!(safe_return_path("//evil.example/pwn"), "/");
        assert_eq!(safe_return_path("https://evil.example"), "/");
        assert_eq!(safe_return_path("/\\evil.example"), "/");
        assert_eq!(safe_return_path("javascript:alert(1)"), "/");
        assert_eq!(safe_return_path(""), "/");
        assert_eq!(safe_return_path(&"/".repeat(600)), "/");
    }

    #[test]
    fn switching_event_preserves_the_rest_of_the_url() {
        assert_eq!(with_event("/event", "2026mabil"), "/event?event=2026mabil");
        assert_eq!(
            with_event("/submission?match=2026x_qm1&team=254", "2026mabil"),
            "/submission?match=2026x_qm1&team=254&event=2026mabil"
        );
        // An existing event parameter is replaced, not duplicated.
        assert_eq!(
            with_event("/event?event=2025old&x=1", "2026mabil"),
            "/event?x=1&event=2026mabil"
        );
        // Clearing it leaves a clean path.
        assert_eq!(with_event("/event?event=2026mabil", ""), "/event");
    }
}

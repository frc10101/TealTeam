//! The service worker, `/sw.js`, and the `/offline` page it falls back to.
//!
//! The worker's source is `src/sw.js`. What it precaches, the build it
//! belongs to, and which pages it may keep for reading with no server
//! ([`crate::saved::SAVED_PATHS`]) are filled in here, so the lists cannot
//! fall out of step with what is actually served. `BUILD_VERSION` (from
//! `build.rs`) changes whenever a static file, a template, or the worker
//! itself does, and a changed `/sw.js` is what makes a browser install the
//! new worker and drop the old caches.
//!
//! The version handshake builds on the same number: `/health` reports it, so
//! a page can tell a new binary is running.

use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{Html, IntoResponse, Response};
use tt_templates::{OfflinePage, Page, PageVersion};

use crate::assets::{ASSETS, BUILD_VERSION};

const SOURCE: &str = include_str!("sw.js");

/// What a page is stamped with, and `/health` reports.
pub fn page_version(state: &crate::startup::AppState) -> PageVersion {
    PageVersion {
        build: BUILD_VERSION.to_string(),
        schema: tt_storage::migrate::latest(),
        form: state.season.version,
    }
}

/// Everything the worker caches at install: the shell page and every static
/// file. Never a page with anyone's data in it.
pub fn precache() -> Vec<String> {
    std::iter::once("/offline".to_string())
        .chain(ASSETS.iter().map(|a| format!("/static/{}", a.path)))
        .collect()
}

/// What the worker caches when the whole shell does not fit: the shell
/// page and the files it loads itself, read from the page so the two cannot
/// drift. On a full phone that is the difference between the shell and the
/// browser's error page; what is left out (the wasm modules, the graph) only
/// makes pages on the device or draws them, and is fetched on the next try.
pub fn essential() -> Vec<String> {
    let html = OfflinePage::default()
        .render_html()
        .expect("the offline page renders");
    let mut list = vec!["/offline".to_string()];
    for attr in [r#"src=""#, r#"href=""#] {
        for (at, _) in html.match_indices(attr) {
            let rest = &html[at + attr.len()..];
            let url = &rest[..rest.find('"').unwrap_or(0)];
            if url.starts_with("/static/") && !list.iter().any(|u| u == url) {
                list.push(url.to_string());
            }
        }
    }
    list
}

pub fn script() -> String {
    SOURCE
        .replace("__BUILD__", BUILD_VERSION)
        .replace(
            "__PRECACHE__",
            &serde_json::to_string(&precache()).expect("strings serialise"),
        )
        .replace(
            "__ESSENTIAL__",
            &serde_json::to_string(&essential()).expect("strings serialise"),
        )
        .replace(
            "__SAVED_PATHS__",
            &serde_json::to_string(crate::saved::SAVED_PATHS).expect("strings serialise"),
        )
}

/// `GET /sw.js`. From the root, so the worker's scope is the whole site.
/// `no-cache`, so the browser's update check always sees the current build.
pub async fn service_worker() -> Response {
    (
        [
            (CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        script(),
    )
        .into_response()
}

/// `GET /offline`: the same bytes for everyone.
pub async fn offline_page() -> Response {
    match OfflinePage::default().render_html() {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            tracing::error!("rendering the offline page: {e}");
            axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_carries_its_build_and_the_whole_shell() {
        let js = script();
        assert!(js.contains(&format!("const BUILD = \"{BUILD_VERSION}\";")));
        assert!(
            !js.contains("__PRECACHE__")
                && !js.contains("__ESSENTIAL__")
                && !js.contains("__BUILD__")
                && !js.contains("__SAVED_PATHS__")
        );
        let list = precache();
        assert_eq!(list[0], "/offline");
        for asset in ASSETS {
            assert!(
                list.contains(&format!("/static/{}", asset.path)),
                "{}",
                asset.path
            );
        }
        assert!(!list.iter().any(|u| u == "/sw.js"), "never itself");
        assert_eq!(BUILD_VERSION.len(), 16);
    }

    #[test]
    fn the_worker_is_told_which_pages_it_may_keep() {
        let js = script();
        assert!(
            js.contains(r#"const SAVED_PATHS = ["/","/help","/teams","#),
            "{js}"
        );
        // Nothing that changes data, signs anyone in, or is an admin's.
        assert!(!crate::saved::SAVED_PATHS.contains(&"/submission"));
        for never in ["/sign-in", "/admin", "/account", "/api"] {
            assert!(
                !crate::saved::SAVED_PATHS
                    .iter()
                    .any(|p| p.starts_with(never)),
                "{never}"
            );
        }
    }

    #[test]
    fn a_full_device_falls_back_to_the_shell_and_what_it_loads() {
        // The shell, then what it loads, when the device is full.
        let list = essential();
        let all = precache();
        assert_eq!(list[0], "/offline");
        for url in [
            "/static/css/site.css",
            "/static/js/link.js",
            "/static/js/shell.js",
            "/static/js/agenda.js",
        ] {
            assert!(list.contains(&url.to_string()), "{url}");
        }
        assert!(list.iter().all(|u| all.contains(u)), "only what is served");
        assert!(list.len() < all.len());
    }

    #[test]
    fn the_shell_holds_nothing_about_anyone() {
        let html = OfflinePage::default().render_html().unwrap();
        assert!(html.contains(r#"id="offline-shell""#));
        assert!(!html.contains("Sign out") && !html.contains("Sign in"));
        assert!(!html.contains("nav-links"), "no one's sections");
        assert!(
            !html.contains("Storage unavailable"),
            "not a snapshot of the server's state"
        );
    }
}

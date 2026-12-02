//! `/static/`, served from inside the binary.
//!
//! The retired binary found `static/` by walking up from its own location and
//! the working directory. That worked under `cargo run` and from
//! `target/release/`, but a binary copied to another machine without the folder beside
//! it served a page with no CSS and no scripts, and said nothing. Migrations,
//! the season, and the templates are already compiled in; now the assets are
//! too, so the binary is the whole deploy (REBUILD_SPEC.md 10).
//!
//! `build.rs` writes the table. Each file carries an ETag of its bytes and is
//! sent `Cache-Control: no-cache`: a browser keeps its copy but asks each time,
//! and the answer is a bodiless 304 until a new binary changes the file.

use axum::extract::Path;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

pub struct Asset {
    /// Relative to `static/`, with `/` separators: `css/site.css`.
    pub path: &'static str,
    /// Quoted, as the header wants it.
    pub etag: &'static str,
    pub bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/static_assets.rs"));

pub fn find(path: &str) -> Option<&'static Asset> {
    ASSETS.iter().find(|a| a.path == path)
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `GET /static/{*path}`. A missing file is a bare 404, as it was from disk.
pub async fn serve(Path(path): Path<String>, headers: HeaderMap) -> Response {
    let Some(asset) = find(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let cache = [(ETAG, asset.etag), (CACHE_CONTROL, "no-cache")];
    let fresh = headers
        .get_all(IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|tag| tag.trim() == asset.etag || tag.trim() == "*");
    if fresh {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    (
        [(CONTENT_TYPE, content_type(asset.path))],
        cache,
        asset.bytes,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_under_static_is_compiled_in() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        let mut stack = vec![root.clone()];
        let mut seen = 0;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                // build.rs stores keys with `/`, the way a URL names them;
                // Windows paths use `\`.
                let key = path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                let asset = find(&key).unwrap_or_else(|| panic!("{key} is not embedded"));
                assert_eq!(asset.bytes, std::fs::read(&path).unwrap(), "{key}");
                seen += 1;
            }
        }
        assert_eq!(seen, ASSETS.len());
        assert!(find("css/site.css").is_some());
    }

    #[test]
    fn types_are_what_browsers_insist_on() {
        // A stylesheet or script served as anything else is refused under
        // `X-Content-Type-Options: nosniff`.
        assert_eq!(content_type("css/site.css"), "text/css; charset=utf-8");
        assert_eq!(content_type("js/live.js"), "text/javascript; charset=utf-8");
        assert_eq!(content_type("README"), "application/octet-stream");
    }

    #[test]
    fn wide_screens_get_a_sidebar_and_paper_gets_no_nav() {
        let css = std::str::from_utf8(find("css/site.css").unwrap().bytes).unwrap();
        let start = css
            .find("@media screen and (min-width: 64rem)")
            .expect("a wide-screen block");
        let block = &css[start..];
        let rule = block
            .split_once("body.has-tabs .nav {")
            .expect("the sidebar rule")
            .1;
        assert!(rule[..rule.find('}').unwrap()].contains("position: fixed"));
        let tabs = css
            .find(r#".nav-links a[aria-current="page"] { background: var(--stripe) bottom"#)
            .expect("the tab row rule");
        assert!(start > tabs, "the sidebar comes after the tab row");
        let print = &css[css.find("@media print").expect("print block")..];
        assert!(print.contains(".nav,"));
    }

    #[test]
    fn the_sidebar_shrinks_to_icons_only_on_wide_screens() {
        let css = std::str::from_utf8(find("css/site.css").unwrap().bytes)
            .unwrap()
            .replace("\r\n", "\n");
        let start = css
            .find("@media screen and (min-width: 64rem)")
            .expect("a wide-screen block");
        let block = &css[start..];
        let block = &block[..block.find("\n}\n").expect("the block's end")];
        assert!(block.contains(
            r#"html[data-sidebar="icons"] body.has-tabs { padding-left: var(--sidebar-icons); }"#
        ));
        assert!(block.contains(r#"html[data-sidebar] body.has-tabs .sidebar-toggle"#));
        // Outside that block (phones, the middle band, no JavaScript) the
        // icons and the button stay hidden.
        let outside = format!("{}{}", &css[..start], &css[start + block.len()..]);
        let icon = outside.split_once(".nav-icon {").expect("the icon rule").1;
        assert!(icon[..icon.find('}').unwrap()].contains("display: none"));
        assert!(outside.contains(".sidebar-toggle { display: none; }"));
        assert!(css.contains("--sidebar-icons: 4rem"));

        let js = std::str::from_utf8(find("js/sidebar.js").expect("embedded").bytes).unwrap();
        for needle in ["\"tt-sidebar\"", "data-sidebar", "localStorage"] {
            assert!(js.contains(needle), "{needle}");
        }
        assert!(
            js.find("apply(current);").unwrap() < js.find("DOMContentLoaded").unwrap(),
            "applied before the page is drawn"
        );
    }

    /// Width and height from a PNG's header.
    fn png_size(bytes: &[u8]) -> (u32, u32) {
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "a PNG");
        let be = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
        (be(16), be(20))
    }

    #[test]
    fn the_manifest_has_what_install_needs_and_every_icon_it_names() {
        // What Chrome checks before it offers to install: a name, a
        // start_url inside the scope, a standalone display, and PNG icons at
        // 192 and 512. Every icon must be embedded, at the size it claims.
        let manifest: serde_json::Value =
            serde_json::from_slice(find("manifest.webmanifest").expect("embedded").bytes)
                .expect("valid JSON");
        assert_eq!(manifest["short_name"], "TealTeam");
        assert!(manifest["name"].as_str().is_some_and(|n| !n.is_empty()));
        assert_eq!(manifest["display"], "standalone");
        let (start, scope) = (
            manifest["start_url"].as_str().unwrap(),
            manifest["scope"].as_str().unwrap(),
        );
        assert!(start.starts_with(scope));

        let mut png_sizes = Vec::new();
        let mut maskable = false;
        for icon in manifest["icons"].as_array().unwrap() {
            let src = icon["src"].as_str().unwrap();
            let asset = find(src.strip_prefix("/static/").expect("under /static/"))
                .unwrap_or_else(|| panic!("{src} is not embedded"));
            assert_eq!(
                content_type(asset.path),
                icon["type"].as_str().unwrap(),
                "{src}"
            );
            maskable |= icon["purpose"] == "maskable";
            if icon["type"] == "image/png" {
                let (w, h) = png_size(asset.bytes);
                assert_eq!(icon["sizes"], format!("{w}x{h}"), "{src}");
                png_sizes.push(w);
            }
        }
        assert!(png_sizes.contains(&192) && png_sizes.contains(&512));
        assert!(maskable, "Android crops icons to its own shape");
        assert_eq!(
            png_size(find("icons/apple-touch-icon.png").unwrap().bytes),
            (180, 180),
            "what iOS puts on the Home Screen"
        );
        assert_eq!(
            content_type("manifest.webmanifest"),
            "application/manifest+json"
        );
    }

    #[test]
    fn etags_differ_between_files() {
        let mut tags: Vec<_> = ASSETS.iter().map(|a| a.etag).collect();
        tags.sort();
        tags.dedup();
        assert_eq!(tags.len(), ASSETS.len());
    }
}

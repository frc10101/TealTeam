//! Startup sequence (F5).
//!
//! The ordering here is a requirement, not a preference. At an event the server
//! is a Raspberry Pi on a folding table and the people restarting it are
//! students in the middle of a competition. A server that boots half-working and
//! says so beats a server that refuses to boot and explains why in a log nobody
//! is reading.
//!
//! So:
//!
//!   1. Load `.env` files, then read config from the environment.
//!   2. Initialise tracing.
//!   3. **Validate config. This is the only fatal step** -- a bad `TEALTEAM_ENV`,
//!      `PORT`, or `FIRST_SYNC_ON_BOOT` is a typo someone can fix, and guessing
//!      at it is how the retired implementation ended up erasing databases.
//!   4. Open the database *lazily*. Does not touch the disk.
//!   5. Probe it. **Failure is logged, not fatal**; the app serves degraded.
//!   6. Start upstream sync in the background, if storage is up. **Never
//!      awaited**: a venue with no internet must not delay the first page.
//!      With it, the watch for a tethered phone (S6). Neither runs on a build
//!      with upstream switched off (F4, `tt_core::upstream::UPSTREAM_ENABLED`).
//!   7. Bind and serve. Failure to bind is fatal -- there is nothing to serve on.

use anyhow::Context;
use axum::Router;
use axum::extract::State;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use std::sync::Arc;
use tracing::{info, warn};
use tt_core::season::{self, SeasonSchema};
use tt_repo::{Health, Repo};
use tt_repo_sqlite::SqliteRepo;
use tt_templates::{HealthPage, Page};

use crate::config::{self, Config};
use crate::upstream::{self, Upstream};

/// Everything a handler needs. Cheap to clone; the contents are shared.
#[derive(Clone)]
pub struct AppState {
    pub repo: Arc<SqliteRepo>,
    /// Parsed once at startup rather than per request. Immutable for the life of
    /// the process, which is what makes the schema version a deployment fact.
    pub season: Arc<SeasonSchema>,
    /// Shared with the background sync, so a manual sync and the loop agree on
    /// the uplink's state and never run two event syncs at once.
    pub upstream: Arc<Upstream>,
    /// Snapshots made in the last minute (S10), shared by everyone asking for
    /// the same one.
    pub snapshots: Arc<crate::snapshot::Cache>,
    /// The key offline tokens are signed with (C9), read once.
    pub tokens: Arc<crate::token::Keys>,
}

/// Steps 1-3, shared by every command.
fn prepare() -> anyhow::Result<Config> {
    // 1-2. Config comes before tracing is configured, so early failures print to
    // stderr rather than vanishing. Tracing then picks up RUST_LOG from the same
    // .env files.
    config::load_dotenv_files();
    init_tracing();
    crate::ask::init_from_env();

    // 3. The only fatal validation step.
    Config::from_env().context("invalid configuration")
}

pub async fn run() -> anyhow::Result<()> {
    let config = prepare()?;
    info!(
        port = config.port,
        database = %config.database_url,
        schema_reset_allowed = config.allow_schema_reset,
        "starting tealteam"
    );
    if config.allow_schema_reset {
        warn!("running in dev mode: destructive schema resets are PERMITTED");
    }

    // 3b. The season schema is embedded, so a bad one is a build failure, not a
    // boot failure. Parsing here turns it into a value the handlers can share.
    let season = season::current_season().context("embedded season schema is invalid")?;
    info!(
        season = season.season,
        name = %season.name,
        version = season.version,
        fields = season.fields().count(),
        "loaded season schema"
    );

    // 4. Lazy: succeeds even if the storage path is unwritable.
    let repo = SqliteRepo::connect(&config.database_url)
        .with_context(|| format!("opening database {}", config.database_url))?;
    log_storage(&config.database_url);

    // 5. Degrade, do not abort.
    let storage_ready = match repo.health().await {
        Health::Ready => {
            // Forward-only. Nothing in this path can drop anything, regardless of
            // configuration -- see tt_repo_sqlite::migrate.
            tt_repo_sqlite::migrate::apply(&repo)
                .await
                .context("applying migrations")?;

            let expired = repo
                .purge_expired_sessions(chrono::Utc::now())
                .await
                .unwrap_or(0);
            if expired > 0 {
                info!("purged {expired} expired session(s)");
            }
            true
        }
        Health::Down => {
            warn!(
                "database unavailable at {} -- serving degraded pages. \
                 Storage-backed features will not work until this is fixed.",
                config.database_url
            );
            false
        }
    };

    let repo = Arc::new(repo);
    let mut upstream = Upstream::from_env();
    // The upstream log (S1): every new FIRST and TBA response, kept beside
    // the tables the sync writes. Only with storage up, like the sync.
    if storage_ready {
        let (recorder, _journal) = tt_upstream::journal::journal(repo.clone());
        upstream = upstream.recording(recorder);
    }
    let state = AppState {
        repo,
        season: Arc::new(season),
        upstream: Arc::new(upstream),
        snapshots: Default::default(),
        tokens: Default::default(),
    };

    // 6. Only with storage up. When it is down, migrations did not run and a
    // sync would have no tables to write to.
    if storage_ready {
        upstream::spawn(
            state.repo.clone(),
            state.upstream.clone(),
            config.first_sync_on_boot,
        );
        crate::tether::spawn(
            state.repo.clone(),
            state.upstream.clone(),
            crate::tether::Watch::new(config.tether_interfaces.clone()),
        );
    } else {
        warn!("upstream sync not started: storage is down");
    }
    // 6b. Backups (Q4), likewise only with storage up.
    if storage_ready {
        crate::backups::spawn(&config);
    }

    // 7. Bind on 0.0.0.0 so LAN clients reach it. Nothing else is reachable from
    // a scout's phone.
    let addr = format!("0.0.0.0:{}", config.port);
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    info!("listening on http://{addr}");

    // 7b. HTTPS beside it (H1), for the secure context the offline client
    // needs. A failure here is logged, not fatal: plain HTTP still serves.
    let app = router(state);
    if let Some((port, source)) = &config.tls
        && let Err(e) = crate::tls::serve(*port, source, app.clone()).await
    {
        warn!("HTTPS is off: {e:#}");
    }

    axum::serve(listener, app).await.context("server error")?;

    Ok(())
}

/// `tt-web bulk-load` (I8).
///
/// Unlike serving, a dead database is fatal here: there is nothing to degrade
/// to, and the point of the command is to find problems before leaving the shop.
pub async fn bulk_load() -> anyhow::Result<()> {
    let config = prepare()?;

    let repo = SqliteRepo::connect(&config.database_url)
        .with_context(|| format!("opening database {}", config.database_url))?;
    log_storage(&config.database_url);
    if !repo.health().await.is_ready() {
        anyhow::bail!("database unavailable at {}", config.database_url);
    }
    tt_repo_sqlite::migrate::apply(&repo)
        .await
        .context("applying migrations")?;

    let repo = Arc::new(repo);
    let (recorder, journal) = tt_upstream::journal::journal(repo.clone());
    let upstream = Upstream::from_env().recording(recorder);
    let loaded = upstream::bulk_load(&repo, &upstream, &mut std::io::stdout()).await;
    // Let the log catch up before the process exits: the journal ends once the
    // last recorder, held by the clients, is gone.
    drop(upstream);
    let _ = journal.await;
    loaded
}

/// Say where the database file is, once, and loudly if it is on the SD card
/// (P3). `connect` reports a URL that does not parse in its own words.
fn log_storage(url: &str) {
    match tt_repo_sqlite::storage::locate(url) {
        Some(at) if at.on_sd_card() => warn!(
            "database is at {} -- an SD card wears out under a database's writes \
             and fails mid-event. Move it to the SSD: docs/event/PI_STORAGE.md",
            at.describe()
        ),
        Some(at) => info!("database is at {}", at.describe()),
        None => {}
    }
}

/// `tt-web backup [folder]` (Q4).
pub async fn backup(to: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    let config = prepare()?;
    log_storage(&config.database_url);
    crate::backups::copy(&config, to, &mut std::io::stdout()).await
}

/// `tt-web check-backup [file]` (Q4).
pub async fn check_backup(file: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    let config = prepare()?;
    crate::backups::check(&config, file, &mut std::io::stdout()).await
}

pub fn router(state: AppState) -> Router {
    use crate::handlers;
    use axum::routing::post;

    // Only for FIRST and TBA. With upstream switched off for this build (F4),
    // it answers "not available on this build" (`upstream::frc_only`).
    let frc_only = Router::new()
        .route("/api/upstream/key", get(crate::bundle::key))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            upstream::frc_only,
        ));
    // FIRST and TBA's sync, or on the FTC build the FTC Events pull when its
    // key is set (F10); otherwise as above (`upstream::sync_available`).
    let sync = Router::new()
        .route("/api/frc/sync", post(handlers::manual_sync))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            upstream::sync_available,
        ));

    Router::new()
        // Pages
        .route("/", get(handlers::home))
        .route("/sign-in", get(handlers::sign_in_page))
        .route("/sign-up", get(handlers::sign_up_page))
        .route("/account", get(handlers::account))
        .route("/help", get(handlers::help))
        .route("/ca.crt", get(crate::tls::ca_certificate))
        .route("/submission", get(handlers::submission))
        .route("/submission/download", get(handlers::download_scout_file))
        .route("/teams", get(handlers::team))
        .route("/notes", get(handlers::notes))
        .route("/graph", get(handlers::graph))
        .route("/compare", get(handlers::compare))
        .route("/lead-scout", get(handlers::lead_scout))
        .route("/lead-scout/assignments", get(handlers::assignments))
        .route("/lead-scout/submissions/{id}", get(handlers::review_page))
        .route("/lead-scout/refused/{id}", get(handlers::refused_page))
        .route("/lead-scout/rankings", get(handlers::rankings))
        .route("/lead-scout/rankings/enter", get(handlers::rankings_entry))
        .route("/drive-coach", get(handlers::drive_coach))
        .route("/lead-scout/weights", get(handlers::weights))
        .route("/lead-scout/schedule", get(handlers::schedule_page))
        .route("/lead-scout/scan", get(handlers::scan_page))
        .route("/pick-list", get(handlers::pick_list))
        .route("/ask", get(crate::ask::get).post(crate::ask::post))
        .route("/admin/db", get(handlers::admin_db))
        .route("/admin/users", get(handlers::admin_users))
        // Forms
        .route("/api/auth/login", post(handlers::login))
        .route("/api/auth/signup", post(handlers::signup))
        .route("/api/auth/logout", post(handlers::logout))
        .route("/api/auth/token", post(crate::token::issue))
        .route(
            "/api/account/change-password",
            post(handlers::change_password),
        )
        .route("/api/submission", post(handlers::submit_observation))
        .route("/api/device/heartbeat", post(handlers::device_heartbeat))
        .route(
            "/api/assignments/match",
            post(handlers::save_match_assignments),
        )
        .route(
            "/api/assignments/clear-match",
            post(handlers::clear_match_assignments),
        )
        .route(
            "/api/assignments/clear",
            post(handlers::clear_all_assignments),
        )
        .route(
            "/api/assignments/auto",
            post(handlers::distribute_assignments),
        )
        .route("/api/devices/{id}/rename", post(handlers::rename_device))
        .route(
            "/api/users/{id}/sign-out",
            post(handlers::sign_out_everywhere),
        )
        .route("/api/admin/users/{id}", post(handlers::save_account))
        .route(
            "/api/admin/users/{id}/password",
            post(handlers::reset_account_password),
        )
        .route("/api/weights", post(handlers::save_weights))
        .route("/api/rankings/manual", post(handlers::save_rankings))
        .route("/api/schedule/import", post(handlers::import_schedule))
        .route("/api/ftc/pull", post(handlers::pull_ftc))
        .route("/api/pick-list", post(handlers::change_pick_list))
        .route(
            "/api/pick-list/doc",
            get(handlers::pick_list_doc).post(handlers::merge_pick_list),
        )
        .route("/api/sync/pull", get(crate::sync::pull))
        .route("/api/sync/stream", get(crate::sync::stream))
        .route("/api/sync/snapshot", get(crate::snapshot::download))
        .route(
            "/api/sync/push",
            post(crate::push::push)
                .options(crate::push::preflight)
                .layer(axum::middleware::map_response(crate::push::open_to_files)),
        )
        .route(
            "/api/sync/bundle",
            post(crate::bundle::push).layer(axum::extract::DefaultBodyLimit::max(
                crate::bundle::MAX_BUNDLE_BYTES,
            )),
        )
        .route("/api/weights/reset", post(handlers::reset_weights))
        .route("/api/refused/{id}/record", post(handlers::record_refused))
        .route("/api/refused/{id}/dismiss", post(handlers::dismiss_refused))
        .route("/api/handoff", post(handlers::receive_handoff))
        .route(
            "/api/observations/{id}/approve",
            post(handlers::approve_observation),
        )
        .route(
            "/api/observations/{id}/decline",
            post(handlers::decline_observation),
        )
        .route(
            "/api/observations/{id}/reopen",
            post(handlers::reopen_observation),
        )
        // Operational
        // The offline shell (C1).
        .route("/sw.js", get(crate::shell::service_worker))
        .route("/offline", get(crate::shell::offline_page))
        .route("/health", get(health_json))
        .route("/status", get(health_page))
        // Compiled in (P5): the binary is the whole deploy.
        .route("/static/{*path}", get(crate::assets::serve))
        .merge(frc_only)
        .merge(sync)
        // Every error a browser would otherwise get as a blank or plain-text
        // screen becomes a page with the nav on it (U10).
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::errors::html_errors,
        ))
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(state)
}

/// Human-readable status. Renders whether or not storage is reachable -- that is
/// the point of it.
async fn health_page(State(state): State<AppState>) -> impl IntoResponse {
    let storage_ready = state.repo.health().await.is_ready();
    let schema_version = if storage_ready {
        state.repo.schema_version().await.unwrap_or(None)
    } else {
        None
    };

    let page = HealthPage {
        storage_ready,
        schema_version,
    };
    match page.render_html() {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            // Templates are checked at build time, so this is close to
            // unreachable -- but rendering is still fallible (formatting, writes).
            tracing::error!("rendering health page: {e}");
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "render error",
            )
                .into_response()
        }
    }
}

/// Machine-readable liveness, for the Pi's autostart supervision.
///
/// Returns 200 even when storage is down: the *process* is alive and serving,
/// which is what a supervisor needs to know. Storage state is in the body.
async fn health_json(State(state): State<AppState>) -> impl IntoResponse {
    let ready = state.repo.health().await.is_ready();
    // The build (C1) is the service worker's cache version, and what S11's
    // version handshake compares against.
    // S11: what a page compares its own stamp with.
    let version = crate::shell::page_version(&state);
    let body = format!(
        r#"{{"storage":"{}","build":"{}","schema":{},"form":{}}}"#,
        if ready { "ready" } else { "down" },
        version.build,
        version.schema,
        version.form
    );
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
}

pub(crate) fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,tower_http=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    fn state_for(url: &str) -> AppState {
        AppState {
            repo: Arc::new(SqliteRepo::connect(url).expect("lazy connect")),
            season: Arc::new(season::current_season().expect("embedded schema")),
            upstream: Arc::new(Upstream::disabled()),
            snapshots: Default::default(),
            tokens: Default::default(),
        }
    }

    /// A state backed by a migrated in-memory database, for tests that write.
    pub(super) async fn migrated_state() -> AppState {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        tt_repo_sqlite::migrate::apply(&repo)
            .await
            .expect("migrate");
        AppState {
            repo: Arc::new(repo),
            season: Arc::new(season::current_season().expect("embedded schema")),
            upstream: Arc::new(Upstream::disabled()),
            snapshots: Default::default(),
            tokens: Default::default(),
        }
    }

    async fn body_string(response: axum::response::Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read body");
        String::from_utf8(bytes.to_vec()).expect("utf8")
    }

    #[tokio::test]
    async fn serves_the_status_page_when_storage_is_healthy() {
        let response = router(state_for("sqlite::memory:"))
            .oneshot(
                Request::builder()
                    .uri("/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("request");

        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_string(response).await.contains("ready"));
    }

    #[tokio::test]
    async fn still_serves_pages_when_storage_is_unreachable() {
        // The requirement this whole startup design exists for: a dead database
        // must not take the HTTP surface down with it.
        let response = router(state_for("sqlite:///nonexistent-dir/tealteam.db"))
            .oneshot(
                Request::builder()
                    .uri("/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("request");

        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_string(response).await.contains("unavailable"));
    }

    #[tokio::test]
    async fn health_endpoint_reports_storage_down_but_still_answers_200() {
        // A supervisor asks "is the process alive"; storage state goes in the body.
        let response = router(state_for("sqlite:///nonexistent-dir/tealteam.db"))
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("request");

        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_str(&body_string(response).await).expect("JSON");
        assert_eq!(body["storage"], "down");
        // S11: the versions a page compares its own with.
        assert_eq!(body["build"], crate::assets::BUILD_VERSION);
        assert_eq!(body["schema"], tt_repo_sqlite::migrate::latest());
        assert!(body["form"].as_i64().is_some());
    }

    #[tokio::test]
    async fn health_endpoint_reports_ready_storage() {
        let response = router(state_for("sqlite::memory:"))
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("request");

        assert!(
            body_string(response)
                .await
                .starts_with(r#"{"storage":"ready","build":""#)
        );
    }
}

#[cfg(test)]
mod flow_tests {
    //! End-to-end tests through the real router, against a migrated in-memory
    //! database. These are the tests that would have caught the retired
    //! implementation's unguarded database viewer.

    use super::tests::migrated_state;
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use axum::response::Response;
    use tower::ServiceExt;

    async fn post(state: &AppState, uri: &str, body: &str, cookie: Option<&str>) -> Response {
        let mut req = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        router(state.clone())
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .expect("request")
    }

    async fn get(state: &AppState, uri: &str, cookie: Option<&str>) -> Response {
        let mut req = Request::builder().method("GET").uri(uri);
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        router(state.clone())
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .expect("request")
    }

    async fn text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Pull the session cookie out of a Set-Cookie header.
    fn session_cookie_from(response: &Response) -> Option<String> {
        let raw = response.headers().get(header::SET_COOKIE)?.to_str().ok()?;
        let pair = raw.split(';').next()?;
        pair.starts_with("tt_session=").then(|| pair.to_string())
    }

    const SIGNUP: &str = "name=Sam&email=sam%40example.com&team_number=10101&password=longenough1&confirm_password=longenough1";

    async fn signed_up(state: &AppState) -> String {
        let response = post(state, "/api/auth/signup", SIGNUP, None).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        session_cookie_from(&response).expect("signup should set a session cookie")
    }

    #[tokio::test]
    async fn a_new_account_can_sign_up_and_lands_signed_in() {
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;

        let body = text(get(&state, "/", Some(&cookie)).await).await;
        assert!(body.contains("Sam"), "home page should greet the user");
        assert!(body.contains("BIOBUZZ"), "and name the season");
    }

    #[tokio::test]
    async fn every_page_says_whether_this_device_reaches_the_server() {
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;

        for (uri, cookie) in [("/sign-in", None), ("/", Some(cookie.as_str()))] {
            let page = text(get(&state, uri, cookie).await).await;
            assert!(page.contains(r#"id="link-chip""#), "{uri}");
            // A page that just came from the server is synced; the script
            // switches to the others, which say what is safe.
            assert!(
                page.contains(r#"data-link="synced" title="Everything you&#39;ve entered is on the server.">Synced"#),
                "{uri}: {page}"
            );
            assert!(page.contains(r#"data-link="offline""#), "{uri}");
            assert!(page.contains("hidden>Offline · nothing unsent"), "{uri}");
            assert!(page.contains(r#"src="/static/js/link.js""#), "{uri}");
        }

        let script = get(&state, "/static/js/link.js", None).await;
        assert_eq!(script.status(), StatusCode::OK);
        assert!(text(script).await.contains(r#"fetch("/health""#));
    }

    #[tokio::test]
    async fn the_sections_are_a_tab_bar_for_the_signed_in_only() {
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;

        // U16: signed in, the sections are there, and the body keeps room for
        // them as a bar along the bottom of a phone's screen.
        let page = text(get(&state, "/", Some(&cookie)).await).await;
        assert!(page.contains(r#"<body class="has-tabs">"#));
        assert!(page.contains(r#"<nav class="nav-links" aria-label="Main">"#));
        assert!(page.contains(r#"src="/static/js/tabs.js""#));
        // Every button in the header is full size.
        assert!(!page.contains("btn-sm"), "{page}");

        // Signed out there is only the sign-in page to be on: no bar at all.
        let page = text(get(&state, "/sign-in", None).await).await;
        assert!(page.contains("<body>"));
        assert!(!page.contains("nav-links"));

        let script = get(&state, "/static/js/tabs.js", None).await;
        assert_eq!(script.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn assets_come_from_inside_the_binary_and_are_revalidated() {
        let state = migrated_state().await;

        let response = get(&state, "/static/css/site.css", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers().clone();
        assert_eq!(headers[header::CONTENT_TYPE], "text/css; charset=utf-8");
        assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
        let etag = headers[header::ETAG].to_str().unwrap().to_owned();
        assert!(text(response).await.contains(".nav-links"));

        // The browser's copy is still good: no body.
        let again = router(state.clone())
            .oneshot(
                Request::get("/static/css/site.css")
                    .header(header::IF_NONE_MATCH, &etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
        assert!(text(again).await.is_empty());

        let script = get(&state, "/static/js/live.js", None).await;
        assert_eq!(
            script.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );

        // Only what was compiled in, never a path out of it.
        for path in [
            "/static/../Cargo.toml",
            "/static/%2e%2e/src/main.rs",
            "/static/",
        ] {
            assert_eq!(
                get(&state, path, None).await.status(),
                StatusCode::NOT_FOUND,
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn every_page_is_installable_and_signed_in_pages_ask_to_keep_data() {
        // C2.
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;
        for (uri, cookie) in [("/sign-in", None), ("/account", Some(cookie.as_str()))] {
            let page = text(get(&state, uri, cookie).await).await;
            assert!(
                page.contains(r#"<link rel="manifest" href="/static/manifest.webmanifest">"#),
                "{uri}"
            );
            assert!(
                page.contains(r#"href="/static/icons/apple-touch-icon.png""#),
                "{uri}"
            );
            // Asking to keep storage is for someone who will store something.
            assert_eq!(
                page.contains("/static/js/persist.js"),
                cookie.is_some(),
                "{uri}"
            );
        }
        let account = text(get(&state, "/account", Some(&cookie)).await).await;
        for state in [
            "unknown",
            "insecure",
            "persisted",
            "best-effort",
            "unsupported",
        ] {
            assert!(
                account.contains(&format!(r#"data-storage="{state}""#)),
                "{state}"
            );
        }

        let manifest = get(&state, "/static/manifest.webmanifest", None).await;
        assert_eq!(
            manifest.headers()[header::CONTENT_TYPE],
            "application/manifest+json"
        );
    }

    #[tokio::test]
    async fn the_service_worker_and_its_shell_are_served_to_anyone() {
        // C1.
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;

        let worker = get(&state, "/sw.js", None).await;
        assert_eq!(worker.status(), StatusCode::OK);
        assert_eq!(
            worker.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(worker.headers()[header::CACHE_CONTROL], "no-cache");
        let js = text(worker).await;
        assert!(js.contains(r#""/offline""#) && js.contains(r#""/static/css/site.css""#));

        // Signed in or not, the shell is the same page, with no one in it.
        let anonymous = text(get(&state, "/offline", None).await).await;
        let signed_in = text(get(&state, "/offline", Some(&cookie)).await).await;
        assert_eq!(anonymous, signed_in);
        assert!(!signed_in.contains("Sam"));
        // C8: where agenda.js draws the scout's kept list, from this device.
        assert!(signed_in.contains(r#"id="offline-agenda""#));
        assert!(signed_in.contains(r#"src="/static/js/agenda.js""#));
        assert!(js.contains(r#""/static/js/agenda.js""#), "precached");
        // C9: the shell can read the kept token, and fetches none.
        assert!(signed_in.contains(r#"<script src="/static/js/token.js" data-user="0""#));
        assert!(js.contains(r#""/static/js/token.js""#), "precached");

        // Every page offers the worker; the script decides whether it may.
        let page = text(get(&state, "/", Some(&cookie)).await).await;
        assert!(page.contains(r#"src="/static/js/shell.js""#));
        // Q6: and the warnings for a device too full to keep it, hidden.
        for state in ["none", "partial"] {
            assert!(
                page.contains(&format!(
                    r#"data-shell-full="{state}" role="status" hidden"#
                )),
                "{state}"
            );
        }
        assert!(js.contains(r#"const ESSENTIAL = ["/offline","#));
        // C9: a signed-in page keeps a token for whoever is signed in.
        assert!(page.contains(r#"<script src="/static/js/token.js" data-user="1""#));
    }

    #[tokio::test]
    async fn pages_carry_the_versions_health_reports_and_a_hidden_banner() {
        // S11.
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;
        let health: serde_json::Value =
            serde_json::from_str(&text(get(&state, "/health", None).await).await).unwrap();

        for (uri, cookie) in [("/", Some(cookie.as_str())), ("/sign-in", None)] {
            let page = text(get(&state, uri, cookie).await).await;
            for (meta, value) in [
                ("tt-build", health["build"].as_str().unwrap().to_string()),
                ("tt-schema", health["schema"].to_string()),
                ("tt-form", health["form"].to_string()),
            ] {
                assert!(
                    page.contains(&format!(r#"<meta name="{meta}" content="{value}">"#)),
                    "{uri}: {meta}"
                );
            }
            assert!(page.contains(r#"id="update-banner""#), "{uri}");
            assert!(
                page.contains(r#"aria-describedby="update-body" hidden>"#),
                "{uri}"
            );
        }
    }

    #[tokio::test]
    async fn a_sync_client_on_another_schema_is_refused_and_told_which_way() {
        // S11.
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;
        let ours = tt_repo_sqlite::migrate::latest();
        let pull = |schema: Option<i64>| {
            let state = state.clone();
            let cookie = cookie.clone();
            async move {
                let uri = match schema {
                    Some(n) => format!("/api/sync/pull?schema={n}"),
                    None => "/api/sync/pull".to_string(),
                };
                let response = get(&state, &uri, Some(&cookie)).await;
                let status = response.status();
                let body: serde_json::Value = serde_json::from_str(&text(response).await).unwrap();
                (status, body)
            }
        };

        let (status, body) = pull(Some(ours - 1)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["action"], "reload", "an older client updates");
        assert_eq!(body["server_schema"], ours);

        let (status, body) = pull(Some(ours + 1)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["action"], "server-behind", "a newer client warns");

        // The same schema, or none said: served, and told the server's.
        for schema in [Some(ours), None] {
            let (status, body) = pull(schema).await;
            assert_eq!(status, StatusCode::OK, "{schema:?}");
            assert_eq!(body["schema"], ours);
            assert!(body["changes"].is_array());
        }

        // The live stream (S8) asks the same question before it starts.
        let refused = get(
            &state,
            &format!("/api/sync/stream?schema={}", ours - 1),
            Some(&cookie),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        let body: serde_json::Value = serde_json::from_str(&text(refused).await).unwrap();
        assert_eq!(body["action"], "reload");
        // A matching one opens; the body is endless, so only its head is read.
        let open = get(
            &state,
            &format!("/api/sync/stream?schema={ours}"),
            Some(&cookie),
        )
        .await;
        assert_eq!(open.status(), StatusCode::OK);
        assert_eq!(open.headers()[header::CONTENT_TYPE], "text/event-stream");
    }

    #[test]
    fn offline_is_never_called_a_mode() {
        // It is a state the app observes (I11), not a toggle. The retired
        // app's "offline mode" is what left scouts unsure what still worked.
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut stack = vec![
            crates.join("tt-templates/templates"),
            crates.join("tt-web/static/js"),
        ];
        let mut read = 0;
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            let words = std::fs::read_to_string(&path).unwrap().to_lowercase();
            read += 1;
            for phrase in ["offline mode", "go offline", "work offline"] {
                assert!(!words.contains(phrase), "{}: {phrase}", path.display());
            }
        }
        assert!(read > 10, "found the templates and scripts");
    }

    #[tokio::test]
    async fn the_first_account_becomes_an_admin() {
        // Otherwise a fresh deployment has nobody who can grant anybody anything.
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;

        let body = text(get(&state, "/account", Some(&cookie)).await).await;
        assert!(body.contains("Admin"));
    }

    #[tokio::test]
    async fn the_second_account_is_an_ordinary_scout() {
        let state = migrated_state().await;
        signed_up(&state).await;

        let response = post(
            &state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let cookie = session_cookie_from(&response).expect("session");

        let body = text(get(&state, "/account", Some(&cookie)).await).await;
        assert!(body.contains("Scout"));
        assert!(!body.contains("Admin"));
    }

    #[tokio::test]
    async fn signing_up_twice_with_one_email_is_refused() {
        let state = migrated_state().await;
        signed_up(&state).await;

        let body = text(post(&state, "/api/auth/signup", SIGNUP, None).await).await;
        assert!(body.contains("already exists"));
    }

    #[tokio::test]
    async fn email_uniqueness_ignores_case_end_to_end() {
        let state = migrated_state().await;
        signed_up(&state).await;

        let body = text(post(
            &state,
            "/api/auth/signup",
            "name=Other&email=SAM%40EXAMPLE.COM&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await)
        .await;
        assert!(body.contains("already exists"));
    }

    #[tokio::test]
    async fn signup_rejects_mismatched_passwords_and_keeps_what_was_typed() {
        let state = migrated_state().await;
        let body = text(post(
            &state,
            "/api/auth/signup",
            "name=Sam&email=sam%40example.com&team_number=10101&password=longenough1&confirm_password=different1",
            None,
        )
        .await)
        .await;

        assert!(body.contains("do not match"));
        // Re-rendering with the input intact is the whole point: retyping a form
        // on a phone is how people give up.
        assert!(body.contains("sam@example.com"));
        assert!(body.contains("10101"));
    }

    #[tokio::test]
    async fn signup_rejects_a_short_password() {
        let state = migrated_state().await;
        let body = text(
            post(
                &state,
                "/api/auth/signup",
                "name=Sam&email=sam%40example.com&password=short&confirm_password=short",
                None,
            )
            .await,
        )
        .await;
        assert!(body.contains("at least 8"));
    }

    #[tokio::test]
    async fn sign_in_works_with_the_right_password() {
        let state = migrated_state().await;
        signed_up(&state).await;

        let response = post(
            &state,
            "/api/auth/login",
            "email=sam%40example.com&password=longenough1",
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(session_cookie_from(&response).is_some());
    }

    #[tokio::test]
    async fn a_wrong_password_and_a_missing_account_give_the_same_message() {
        // Anything more specific turns the login form into a way to discover
        // which email addresses are registered.
        let state = migrated_state().await;
        signed_up(&state).await;

        // Both go back to the same page (post/redirect/get), with no cookie.
        for body in [
            "email=sam%40example.com&password=wrongpassword",
            "email=nobody%40example.com&password=wrongpassword",
        ] {
            let refused = post(&state, "/api/auth/login", body, None).await;
            assert_eq!(refused.status(), StatusCode::SEE_OTHER);
            assert_eq!(refused.headers()[header::LOCATION], "/sign-in?failed=1");
            assert!(refused.headers().get(header::SET_COOKIE).is_none());
        }
        let page = text(get(&state, "/sign-in?failed=1", None).await).await;
        assert!(page.contains("Invalid email or password"));
        let plain = text(get(&state, "/sign-in", None).await).await;
        assert!(!plain.contains("Invalid email or password"));
    }

    #[tokio::test]
    async fn sign_up_refusals_say_what_is_wrong_in_words() {
        let state = migrated_state().await;
        signed_up(&state).await;
        let try_one = |team: &'static str, pw: &'static str| {
            let state = state.clone();
            async move {
                let body = format!(
                    "name=Ann&email=ann%40example.com&team_number={team}&password={pw}&confirm_password={pw}"
                );
                text(post(&state, "/api/auth/signup", &body, None).await).await
            }
        };
        let short = try_one("10101", "short").await;
        assert!(
            short.contains("Your password must be at least 8 characters."),
            "{short}"
        );
        assert!(!short.contains("invalid value"));
        let big = try_one("999999999999", "longenough1").await;
        assert!(big.contains("That team number is too large."), "{big}");
        let bad = try_one("abc", "longenough1").await;
        assert!(
            bad.contains("Team number must be a whole number, 1 or more"),
            "{bad}"
        );
    }

    #[tokio::test]
    async fn signing_out_invalidates_the_session() {
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;

        post(&state, "/api/auth/logout", "", Some(&cookie)).await;

        // The same cookie must no longer authenticate.
        let response = get(&state, "/account", Some(&cookie)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers().get(header::LOCATION).unwrap(),
            "/sign-in"
        );
    }

    // ── Guards ──────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn anonymous_visitors_are_sent_to_sign_in() {
        let state = migrated_state().await;
        for path in [
            "/account",
            "/submission",
            "/lead-scout",
            "/lead-scout/assignments",
            "/drive-coach",
            "/ask",
            "/admin/db",
        ] {
            let response = get(&state, path, None).await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
            assert_eq!(
                response.headers().get(header::LOCATION).unwrap(),
                "/sign-in",
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn a_scout_without_the_role_is_sent_home_not_shown_a_403() {
        let state = migrated_state().await;
        signed_up(&state).await; // first account: admin

        let response = post(
            &state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let scout = session_cookie_from(&response).expect("session");

        for path in [
            "/lead-scout",
            "/lead-scout/assignments",
            "/drive-coach",
            "/ask",
            "/admin/db",
        ] {
            let response = get(&state, path, Some(&scout)).await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
            assert_eq!(
                response.headers().get(header::LOCATION).unwrap(),
                "/",
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn an_admin_reaches_the_privileged_pages() {
        let state = migrated_state().await;
        let admin = signed_up(&state).await;

        for path in [
            "/lead-scout",
            "/lead-scout/assignments",
            "/drive-coach",
            "/ask",
            "/submission",
            "/admin/db",
        ] {
            let response = get(&state, path, Some(&admin)).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }
    }

    #[tokio::test]
    async fn the_assistant_says_it_is_not_set_up_rather_than_failing() {
        let state = migrated_state().await;
        let admin = signed_up(&state).await;
        let body = text(get(&state, "/ask", Some(&admin)).await).await;
        assert!(body.contains("not set up on this server"), "{body}");
        assert!(!body.contains("name=\"question\""));
        let response = post(&state, "/ask", "question=who%20parks%3F", Some(&admin)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(text(response).await.contains("not set up on this server"));
    }

    #[tokio::test]
    async fn the_nav_does_not_link_pages_a_scout_cannot_open() {
        let state = migrated_state().await;
        signed_up(&state).await;
        let response = post(
            &state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let scout = session_cookie_from(&response).expect("session");

        let body = text(get(&state, "/", Some(&scout)).await).await;
        assert!(!body.contains("/lead-scout"));
        assert!(!body.contains("/drive-coach"));
        assert!(!body.contains("/admin/db"));
    }

    #[tokio::test]
    async fn help_is_public_and_every_page_links_it() {
        let state = migrated_state().await;
        let anonymous = get(&state, "/help", None).await;
        assert_eq!(anonymous.status(), StatusCode::OK);
        let body = text(anonymous).await;
        assert!(body.contains("held on this device, not saved"), "{body}");
        assert!(body.contains("Server out of reach?"), "{body}");
        // Signed out there is no team box: team pages need a session.
        assert!(!body.contains(r#"action="/teams""#), "{body}");

        let admin = signed_up(&state).await;
        let home = text(get(&state, "/", Some(&admin)).await).await;
        assert!(home.contains(r#"<a href="/help">Help</a>"#), "{home}");
        assert!(home.contains(r#"action="/teams""#), "{home}");
        assert!(home.contains(r#"name="team""#), "{home}");
    }

    #[tokio::test]
    async fn the_account_page_does_not_say_nothing_is_kept_over_http() {
        let state = migrated_state().await;
        let admin = signed_up(&state).await;
        let body = text(get(&state, "/account", Some(&admin)).await).await;
        assert!(!body.contains("keeps nothing on the device"), "{body}");
        assert!(body.contains("held"), "{body}");
    }

    // ── Admin database viewer (U17) ─────────────────────────────────────────

    #[tokio::test]
    async fn the_database_viewer_never_shows_sessions_or_the_token_key() {
        let state = migrated_state().await;
        let admin = signed_up(&state).await;

        let body = text(get(&state, "/admin/db", Some(&admin)).await).await;
        assert!(
            body.contains(">users<"),
            "ordinary tables still list: {body}"
        );
        assert!(!body.contains(">sessions<"), "{body}");
        assert!(!body.contains(">token_key<"), "{body}");

        // Asking for one directly, not only picking it from the list, is
        // refused the same way: skipping exactly this check is how the
        // retired viewer leaked every session row (REBUILD_SPEC.md 12.4).
        for hidden in ["sessions", "token_key"] {
            let direct =
                text(get(&state, &format!("/admin/db?table={hidden}"), Some(&admin)).await).await;
            assert!(
                !direct.contains("<h2>"),
                "{hidden} must not render a table view: {direct}"
            );
        }
    }

    #[tokio::test]
    async fn the_database_viewer_masks_emails_and_has_no_form_to_write_with() {
        let state = migrated_state().await;
        let admin = signed_up(&state).await; // sam@example.com

        let body = text(get(&state, "/admin/db?table=users", Some(&admin)).await).await;
        assert!(!body.contains("sam@example.com"), "{body}");
        assert!(body.contains("••••••"), "a masked cell: {body}");
        assert!(
            body.contains("Sam"),
            "a non-secret column still shows: {body}"
        );

        // Nothing in the page's content can mutate anything, even though the
        // header's sign-out form (present on every signed-in page) does post.
        let main = body
            .split("<main")
            .nth(1)
            .and_then(|s| s.split("</main>").next())
            .unwrap_or_default();
        assert!(
            !main.contains("<form"),
            "the viewer must be read-only: {main}"
        );
    }

    // ── Account administration (G1) ─────────────────────────────────────────

    const KIM: &str =
        "name=Kim&email=kim%40example.com&password=longenough1&confirm_password=longenough1";

    /// Sam (admin, id 1) and Kim (scout, id 2), both signed in.
    async fn admin_and_scout(state: &AppState) -> (String, String) {
        let admin = signed_up(state).await;
        let response = post(state, "/api/auth/signup", KIM, None).await;
        (admin, session_cookie_from(&response).expect("session"))
    }

    #[tokio::test]
    async fn nobody_but_an_admin_reaches_account_administration() {
        let state = migrated_state().await;
        let (_, scout) = admin_and_scout(&state).await;

        let anonymous = get(&state, "/admin/users", None).await;
        assert_eq!(location(&anonymous), "/sign-in");
        assert_eq!(
            location(&get(&state, "/admin/users", Some(&scout)).await),
            "/"
        );

        // A scout cannot make themselves an admin, or reset anybody's password.
        let promoted = post(&state, "/api/admin/users/2", "is_admin=on", Some(&scout)).await;
        assert_eq!(location(&promoted), "/");
        let reset = post(
            &state,
            "/api/admin/users/1/password",
            "new_password=takenover1",
            Some(&scout),
        )
        .await;
        assert_eq!(location(&reset), "/");
        let kim = state.repo.user_by_id(2).await.unwrap().unwrap();
        assert!(!kim.roles.is_admin);
        let signed_in = post(
            &state,
            "/api/auth/login",
            "email=sam%40example.com&password=longenough1",
            None,
        )
        .await;
        assert!(
            session_cookie_from(&signed_in).is_some(),
            "Sam's password stands"
        );
    }

    #[tokio::test]
    async fn an_admin_lists_accounts_and_makes_a_scout_a_lead_on_a_team() {
        let state = migrated_state().await;
        let (admin, scout) = admin_and_scout(&state).await;
        post(
            &state,
            "/api/auth/login",
            "email=kim%40example.com&password=longenough1",
            None,
        )
        .await;

        let body = text(get(&state, "/admin/users", Some(&admin)).await).await;
        assert!(body.contains("kim@example.com"), "{body}");
        assert!(body.contains("10101"), "Sam's team: {body}");
        assert!(body.contains("just now"), "Kim's last sign-in: {body}");
        assert!(body.contains("Never"), "Sam signed up, never in: {body}");
        assert!(
            body.contains(r#"href="/admin/users">Accounts</a>"#),
            "{body}"
        );

        let saved = post(
            &state,
            "/api/admin/users/2",
            "team_number=254&is_lead_scout=on",
            Some(&admin),
        )
        .await;
        assert_eq!(location(&saved), "/admin/users?done=saved&id=2#account-2");
        let kim = state.repo.user_by_id(2).await.unwrap().unwrap();
        assert_eq!(kim.team_number, Some(254));
        assert!(kim.roles.is_lead_scout && !kim.roles.is_admin && !kim.roles.is_coach);
        assert_eq!(
            get(&state, "/lead-scout", Some(&scout)).await.status(),
            StatusCode::OK,
            "on Kim's very next page"
        );
        let after = text(get(&state, location(&saved), Some(&admin)).await).await;
        assert!(after.contains("Saved Kim."), "{after}");

        let bad = post(
            &state,
            "/api/admin/users/2",
            "team_number=ten",
            Some(&admin),
        )
        .await;
        assert!(location(&bad).contains("done=bad-team"));
        let kim = state.repo.user_by_id(2).await.unwrap().unwrap();
        assert_eq!(kim.team_number, Some(254), "nothing changed");
        assert!(kim.roles.is_lead_scout);
    }

    #[tokio::test]
    async fn the_last_admin_cannot_be_removed() {
        let state = migrated_state().await;
        let (admin, _) = admin_and_scout(&state).await;

        let refused = post(
            &state,
            "/api/admin/users/1",
            "is_lead_scout=on",
            Some(&admin),
        )
        .await;
        assert!(location(&refused).contains("done=last-admin"));
        let sam = state.repo.user_by_id(1).await.unwrap().unwrap();
        assert!(sam.roles.is_admin, "still an admin");
        let body = text(get(&state, location(&refused), Some(&admin)).await).await;
        assert!(body.contains("Sam is the only admin"), "{body}");

        // With Kim made an admin too, Sam may step down.
        post(&state, "/api/admin/users/2", "is_admin=on", Some(&admin)).await;
        let stepped = post(&state, "/api/admin/users/1", "", Some(&admin)).await;
        assert!(location(&stepped).contains("done=saved"));
        assert!(
            !state
                .repo
                .user_by_id(1)
                .await
                .unwrap()
                .unwrap()
                .roles
                .is_admin
        );
    }

    #[tokio::test]
    async fn a_reset_password_works_and_ends_that_accounts_sessions() {
        let state = migrated_state().await;
        let (admin, scout) = admin_and_scout(&state).await;

        let short = post(
            &state,
            "/api/admin/users/2/password",
            "new_password=short",
            Some(&admin),
        )
        .await;
        assert!(location(&short).contains("done=short-password"));
        assert_eq!(
            get(&state, "/account", Some(&scout)).await.status(),
            StatusCode::OK
        );

        let reset = post(
            &state,
            "/api/admin/users/2/password?event=2026miket",
            "new_password=brandnew99",
            Some(&admin),
        )
        .await;
        let back = location(&reset);
        assert_eq!(
            back,
            "/admin/users?event=2026miket&done=reset&id=2#account-2"
        );
        assert!(
            !back.contains("brandnew99"),
            "the password never rides in a URL"
        );

        assert_eq!(
            location(&get(&state, "/account", Some(&scout)).await),
            "/sign-in"
        );
        assert_eq!(
            state.repo.token_epoch(2).await.unwrap(),
            1,
            "offline tokens too"
        );
        assert_eq!(
            get(&state, "/admin/users", Some(&admin)).await.status(),
            StatusCode::OK,
            "the admin who reset it stays signed in"
        );
        let old = post(
            &state,
            "/api/auth/login",
            "email=kim%40example.com&password=longenough1",
            None,
        )
        .await;
        assert!(
            session_cookie_from(&old).is_none(),
            "the old password is gone"
        );
        let new = post(
            &state,
            "/api/auth/login",
            "email=kim%40example.com&password=brandnew99",
            None,
        )
        .await;
        assert!(session_cookie_from(&new).is_some());
    }

    // ── Password change ─────────────────────────────────────────────────────

    #[tokio::test]
    async fn a_password_can_be_changed_and_the_new_one_works() {
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;

        let body = text(
            post(
                &state,
                "/api/account/change-password",
                "current_password=longenough1&new_password=brandnew12&confirm_password=brandnew12",
                Some(&cookie),
            )
            .await,
        )
        .await;
        assert!(body.contains("Password changed"));

        let response = post(
            &state,
            "/api/auth/login",
            "email=sam%40example.com&password=brandnew12",
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn changing_a_password_requires_the_current_one() {
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;

        let body = text(
            post(
                &state,
                "/api/account/change-password",
                "current_password=notitatall&new_password=brandnew12&confirm_password=brandnew12",
                Some(&cookie),
            )
            .await,
        )
        .await;
        assert!(body.contains("Current password is incorrect"));
    }

    // ── Devices ─────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn a_heartbeat_registers_a_device() {
        let state = migrated_state().await;
        let response = post(
            &state,
            "/api/device/heartbeat",
            "",
            Some("tt_device=0191f7ac-1234-7000-8000-abcdefabcdef"),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        assert!(text(response).await.contains("\"status\":\"ok\""));

        let devices = state.repo.list_devices().await.expect("list");
        assert_eq!(devices.len(), 1);
        assert!(devices[0].last_seen_at.is_some());
    }

    #[tokio::test]
    async fn a_heartbeat_without_a_device_id_still_answers_200() {
        // A scout's tablet losing its cookie must not produce a console error.
        let state = migrated_state().await;
        let response = post(&state, "/api/device/heartbeat", "", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(state.repo.list_devices().await.expect("list").len(), 0);
    }

    #[tokio::test]
    async fn a_borrowed_tablet_keeps_the_team_it_was_first_seen_with() {
        let state = migrated_state().await;
        let cookie_a = signed_up(&state).await; // team 10101

        let device = "tt_device=0191f7ac-1234-7000-8000-abcdefabcdef";
        post(
            &state,
            "/api/device/heartbeat",
            "",
            Some(&format!("{cookie_a}; {device}")),
        )
        .await;

        // Someone from another team picks up the same tablet.
        post(
            &state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&team_number=254&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let response = post(
            &state,
            "/api/auth/login",
            "email=kim%40example.com&password=longenough1",
            None,
        )
        .await;
        let cookie_b = session_cookie_from(&response).expect("session");
        post(
            &state,
            "/api/device/heartbeat",
            "",
            Some(&format!("{cookie_b}; {device}")),
        )
        .await;

        let devices = state.repo.list_devices().await.expect("list");
        assert_eq!(devices[0].team_number, Some(10101), "first team wins");
    }

    // ── Manual sync (I13) ───────────────────────────────────────────────────

    use crate::upstream::test_support::{EVENTS, first_stub, upstream_at};

    const BROWSER_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

    async fn with_first_stub(state: AppState) -> AppState {
        let base = first_stub(EVENTS).await;
        AppState {
            upstream: Arc::new(upstream_at(Some(&base), false)),
            ..state
        }
    }

    async fn sync_request(state: &AppState, accept: &str, cookie: Option<&str>) -> Response {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/frc/sync")
            .header(header::ACCEPT, accept);
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        router(state.clone())
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .expect("request")
    }

    #[tokio::test]
    async fn only_leads_and_admins_can_trigger_a_sync() {
        let state = with_first_stub(migrated_state().await).await;

        let anonymous = sync_request(&state, "*/*", None).await;
        assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
        assert_eq!(anonymous.headers()[header::LOCATION], "/sign-in");

        signed_up(&state).await; // the first account, an admin
        let response = post(
            &state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let scout = session_cookie_from(&response).expect("session");
        let refused = sync_request(&state, "*/*", Some(&scout)).await;
        assert_eq!(refused.status(), StatusCode::SEE_OTHER);
        assert_eq!(refused.headers()[header::LOCATION], "/");

        assert!(
            state.repo.list_events().await.unwrap().is_empty(),
            "neither refused request may have synced anything"
        );
    }

    #[tokio::test]
    async fn a_script_gets_json_counts() {
        let state = with_first_stub(migrated_state().await).await;
        let admin = signed_up(&state).await;

        let response = sync_request(&state, "*/*", Some(&admin)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&text(response).await).expect("json");

        assert_eq!(body["ok"], true, "{body}");
        assert_eq!(body["events"], 1);
        assert_eq!(body["teams"], 2);
        assert_eq!(body["problems"], serde_json::json!([]));
        assert_eq!(state.repo.list_events().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_sync_button_gets_the_page_back_with_the_outcome() {
        let state = with_first_stub(migrated_state().await).await;
        let admin = signed_up(&state).await;

        let response = sync_request(&state, BROWSER_ACCEPT, Some(&admin)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;

        assert!(body.contains("Synced 1 event(s) and 2 team(s)."), "{body}");
        assert!(
            body.contains("just now"),
            "the card shows the sync that just ran"
        );
        assert!(body.contains("Sync now"), "and the button, to go again");
    }

    #[tokio::test]
    async fn the_lead_scout_page_says_what_upstream_is_configured() {
        let state = migrated_state().await; // no credentials at all
        let admin = signed_up(&state).await;

        let body = text(get(&state, "/lead-scout", Some(&admin)).await).await;

        assert!(body.contains("FIRST and TBA data"));
        assert!(
            body.contains("Not checked yet"),
            "unknown, not \"No internet\""
        );
        assert!(body.contains("never"));
        assert_eq!(body.matches("not configured").count(), 2, "FIRST and TBA");
        assert!(
            !body.contains("<dt>Stored</dt>"),
            "no event, nothing to count"
        );
    }

    // ── No render waits on upstream (U15) ───────────────────────────────────

    #[tokio::test]
    async fn no_page_asks_upstream_even_when_storage_has_nothing() {
        use crate::upstream::test_support::{hanging_stub, upstream_everywhere};
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        let (base, calls) = hanging_stub().await;
        let state = AppState {
            upstream: Arc::new(upstream_everywhere(&base)),
            ..migrated_state().await
        };
        // The two gaps the retired server filled from FIRST mid-render: an
        // event with a schedule but no roster, and teams with no local events.
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[]).await;
        seed_match(&state, 1, true).await;
        seed_match(&state, 2, false).await;
        seed_event(&state, "2026bare", "Nothing Yet", (5, 7), &[]).await;
        let admin = signed_up(&state).await;

        for uri in [
            "/",
            "/account",
            "/status",
            "/submission?event=2026now",
            "/submission?event=2026now&match=2026now_qm2&team=254",
            "/submission?event=2026bare",
            "/teams?event=2026now",
            "/teams?event=2026now&team=254",
            "/teams?event=2026now&team=9999",
            "/teams?event=2026bare&team=254",
            "/lead-scout?event=2026now",
            "/lead-scout/assignments?event=2026now",
            "/lead-scout/rankings?event=2026now",
            "/lead-scout/rankings/enter?event=2026now",
            "/lead-scout/weights?event=2026now",
            "/drive-coach?event=2026now",
            "/pick-list?event=2026now",
        ] {
            let response =
                tokio::time::timeout(Duration::from_secs(5), get(&state, uri, Some(&admin)))
                    .await
                    .unwrap_or_else(|_| panic!("{uri} waited on upstream"));
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "no render may call upstream"
        );
    }

    // ── Upstream switched off for this build (F4) ───────────────────────────

    #[tokio::test]
    async fn this_build_never_reaches_upstream_and_its_frc_pages_say_so() {
        use crate::upstream::test_support::{hanging_stub, upstream_everywhere};
        use std::sync::atomic::Ordering;

        // What the server builds at boot, whatever the environment holds.
        let booted = Upstream::from_env();
        assert!(!booted.enabled);
        assert!(booted.first.is_none() && booted.tba.is_none());

        // Clients pointed at a stub that counts every request, then switched
        // off: the switch holds even with credentials configured.
        let (base, calls) = hanging_stub().await;
        let mut off = upstream_everywhere(&base);
        off.enabled = false;
        let state = AppState {
            upstream: Arc::new(off),
            ..migrated_state().await
        };
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[10101, 254]).await;
        seed_match(&state, 1, false).await;
        let admin = signed_up(&state).await;

        // Nothing is started: no boot fetch, no TBA loop, no tether watch.
        assert!(upstream::spawn(state.repo.clone(), state.upstream.clone(), true).is_none());
        let watch = crate::tether::Watch::new(vec!["usb0".into()]);
        assert!(crate::tether::spawn(state.repo.clone(), state.upstream.clone(), watch).is_none());
        // A phone plugged in, a sync asked for, a bulk load: none fetch.
        upstream::tether_up(&state.repo, &state.upstream).await;
        let manual = upstream::sync_now(&state.repo, &state.upstream).await;
        assert!(!manual.ok && !manual.pass_started, "{manual:?}");
        let mut out = Vec::new();
        let loaded = upstream::bulk_load(&state.repo, &state.upstream, &mut out).await;
        assert!(loaded.unwrap_err().to_string().contains("not available"));

        let send = |method: &str, uri: &str, accept: &str| {
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::COOKIE, &admin)
                .header(header::ACCEPT, accept)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::empty())
                .unwrap()
        };
        // With no FTC Events key either, "Sync now" has nothing to pull: a
        // browser gets a page saying so, with the nav to go on from.
        for (method, uri) in [("POST", "/api/frc/sync?event=2026now")] {
            let response = router(state.clone())
                .oneshot(send(method, uri, "text/html"))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
            let body = text(response).await;
            assert!(body.contains("Not available on this build"), "{uri}");
            assert!(body.contains(r#"href="/submission"#), "{uri}: the nav");
        }
        // A lead scout's tablet asking for the TBA key (S7) is refused.
        let key = router(state.clone())
            .oneshot(send("GET", "/api/upstream/key", "*/*"))
            .await
            .unwrap();
        assert_eq!(key.status(), StatusCode::NOT_FOUND);
        let key = text(key).await;
        assert!(!key.contains("\"tba\""), "{key}");
        assert!(key.contains("not available on this build"), "{key}");

        // The drive coach panel and typing the rankings in are back (F10),
        // as FRC's are before any data: navigation leads there, and no page
        // offers a sync it cannot do or says FIRST or TBA.
        for uri in [
            "/?event=2026now",
            "/lead-scout?event=2026now",
            "/lead-scout/rankings?event=2026now",
            "/lead-scout/rankings/enter?event=2026now",
            "/drive-coach?event=2026now",
        ] {
            let response = get(&state, uri, Some(&admin)).await;
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            let body = text(response).await;
            assert!(!body.contains("Sync now"), "{uri} offers a sync");
            assert!(!body.contains("Blue Alliance"), "{uri}");
            assert!(!body.contains("Not available on this build"), "{uri}");
        }
        let rankings =
            text(get(&state, "/lead-scout/rankings?event=2026now", Some(&admin)).await).await;
        assert!(rankings.contains("Rank comes from FTC Events, and none has been synced yet."));
        assert!(rankings.contains(r#"href="/lead-scout/rankings/enter?event=2026now""#));
        let home = text(get(&state, "/?event=2026now", Some(&admin)).await).await;
        assert!(
            home.contains(r#"href="/drive-coach?event=2026now""#),
            "{home}"
        );

        assert_eq!(calls.load(Ordering::SeqCst), 0, "nothing reached upstream");
    }

    // ── Event selection and summary (U2, U3) ────────────────────────────────

    /// Store an event running from `start` to `end` days from today, with the
    /// given teams on its roster.
    async fn seed_event(state: &AppState, key: &str, name: &str, days: (i64, i64), teams: &[i32]) {
        use tt_core::records::{Event, Team};
        let now = chrono::Utc::now();
        let today = now.date_naive();
        let event = Event {
            key: key.into(),
            name: name.into(),
            location: Some("Boston, MA".into()),
            timezone: None,
            start_date: Some(today + chrono::TimeDelta::days(days.0)),
            end_date: Some(today + chrono::TimeDelta::days(days.1)),
            event_code: None,
            event_type: None,
            district_key: None,
            week: None,
        };
        state.repo.upsert_event(&event, now).await.expect("event");
        for &number in teams {
            let team = Team {
                number,
                name: format!("Team {number}"),
                nickname: None,
                school: None,
                city: None,
                state: None,
                country: None,
                rookie_year: None,
                website: None,
            };
            state.repo.upsert_team(&team, now).await.expect("team");
            state
                .repo
                .link_event_team(key, number, now)
                .await
                .expect("link");
        }
    }

    #[tokio::test]
    async fn home_summarises_the_event_running_today() {
        let state = migrated_state().await;
        seed_event(&state, "2026past", "Last Month", (-30, -28), &[10101]).await;
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[254, 10101]).await;
        let cookie = signed_up(&state).await; // team 10101

        let body = text(get(&state, "/", Some(&cookie)).await).await;

        assert!(body.contains("2 teams · 0 matches"), "{body}");
        assert!(body.contains(r#"<li class="you"><a href="/teams?"#));
        assert!(body.contains(r#"team=10101"><strong>10101</strong>"#));
        assert!(!body.contains("Your team is not listed"));
        assert!(body.contains(r#"<option value="2026now" selected>"#));
    }

    #[tokio::test]
    async fn the_event_in_the_url_wins_and_every_link_keeps_it() {
        let state = migrated_state().await;
        seed_event(&state, "2026past", "Last Month", (-30, -28), &[10101]).await;
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[10101]).await;
        let cookie = signed_up(&state).await; // an admin, so every link shows

        let body = text(get(&state, "/?event=2026past", Some(&cookie)).await).await;

        assert!(body.contains(r#"team=10101"><strong>10101</strong>"#));
        assert!(body.contains(r#"<option value="2026past" selected>"#));
        for link in ["/submission", "/lead-scout", "/drive-coach"] {
            assert!(
                body.contains(&format!(r#"href="{link}?event=2026past""#)),
                "{link} should carry the event"
            );
        }

        // And the next page keeps showing it.
        let next = text(get(&state, "/lead-scout?event=2026past", Some(&cookie)).await).await;
        assert!(next.contains(r#"<option value="2026past" selected>"#));
        assert!(next.contains(r#"action="/api/frc/sync?event=2026past""#));
    }

    #[tokio::test]
    async fn a_team_missing_from_the_roster_is_told_so() {
        let state = migrated_state().await;
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[254]).await;
        let cookie = signed_up(&state).await; // team 10101, on no roster

        let body = text(get(&state, "/", Some(&cookie)).await).await;

        assert!(
            body.contains(r#"id="event-summary""#) && body.contains("<strong>254</strong>"),
            "still offered the event"
        );
        assert!(body.contains("Your team is not listed for this event yet."));
    }

    #[tokio::test]
    async fn an_unknown_event_is_named_and_the_page_still_works() {
        let state = migrated_state().await;
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[]).await;

        let response = get(&state, "/?event=2026nope", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;

        assert!(body.contains("There is no event “2026nope” on this server"));
        assert!(
            body.contains(r#"id="event-summary""#) && body.contains("0 teams · 0 matches"),
            "the default instead"
        );
    }

    #[tokio::test]
    async fn an_empty_database_says_how_to_load_events() {
        let state = migrated_state().await;
        let body = text(get(&state, "/", None).await).await;
        assert!(body.contains("No events have been loaded yet."));
        assert!(!body.contains("event-switcher\""), "no empty switcher");
    }

    #[tokio::test]
    async fn sign_in_has_no_event_switcher() {
        let state = migrated_state().await;
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[]).await;
        let body = text(get(&state, "/sign-in", None).await).await;
        assert!(!body.contains("event-switcher\""));
    }

    // ── Scouting (U4) ───────────────────────────────────────────────────────

    const RECORD_ID: &str = "0191f7ac-1234-7000-8000-000000000001";
    const DEVICE: &str = "tt_device=0191f7ac-1234-7000-8000-abcdefabcdef";

    async fn seed_match(state: &AppState, number: i32, played: bool) {
        use tt_core::matches::CompLevel;
        use tt_core::records::MatchRecord;
        let record = MatchRecord {
            key: format!("2026now_qm{number}"),
            event_key: "2026now".into(),
            comp_level: CompLevel::Qualification,
            set_number: 1,
            match_number: number,
            // Only 10101 and 254 are on the synced roster; 1 and 2 are not.
            red: [Some(10101), Some(254)],
            blue: [Some(1), Some(2)],
            red_score: None,
            blue_score: None,
            winner: None,
            played,
            scheduled_at: None,
            actual_at: None,
        };
        state
            .repo
            .upsert_match(&record, chrono::Utc::now())
            .await
            .expect("match");
    }

    /// An event running now with Q1 played and Q2 not, and a signed-in scout on
    /// team 10101 whose tablet has checked in. Returns the scout's cookies.
    async fn scouting() -> (AppState, String) {
        let state = migrated_state().await;
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[10101, 254]).await;
        seed_match(&state, 1, true).await;
        seed_match(&state, 2, false).await;
        let cookies = format!("{}; {DEVICE}", signed_up(&state).await);
        post(&state, "/api/device/heartbeat", "", Some(&cookies)).await;
        (state, cookies)
    }

    fn observation_form(team: i32, record_id: &str, answers: &str) -> String {
        format!("match=2026now_qm2&team={team}&record_id={record_id}&{answers}")
    }

    /// What a browser posts: every counter (untouched ones at their rendered
    /// 0), ticked boxes only, and the text.
    const GOOD_ANSWERS: &str = "f.robot_status=played&f.auto_launched=0&f.launched=9\
                                &f.teleop_park=on&f.fouls_observed=0&f.notes=tippy+on+the+ramp";

    #[tokio::test]
    async fn a_pull_streams_changes_and_deletions_and_holds_back_other_teams_notes_and_lists() {
        // S2. Sam is on 10101 and scouts 254 with a note; Kim is on 254.
        let (state, sam) = scouting().await;
        let response = post(
            &state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&team_number=254&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let kim = session_cookie_from(&response).expect("kim");
        post(
            &state,
            "/api/submission?event=2026now",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&sam),
        )
        .await;
        state.repo.with(|c| c.execute("INSERT INTO pick_list_entries (client_record_id, owning_team, event_key, picked_team, \
             created_at, updated_at) VALUES ('pick-1', 10101, '2026now', 254, 'x', 'x')", []))
        .unwrap();
        let pull = |cookie: String, query: String| {
            let state = state.clone();
            async move {
                let body =
                    text(get(&state, &format!("/api/sync/pull?{query}"), Some(&cookie)).await)
                        .await;
                serde_json::from_str::<serde_json::Value>(&body).expect("json")
            }
        };
        let of = |view: &serde_json::Value, entity: &str| -> Vec<serde_json::Value> {
            view["changes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["entity"] == entity)
                .cloned()
                .collect()
        };

        let early = pull(sam.clone(), String::new()).await;
        assert!(
            of(&early, "observation").is_empty(),
            "not yet two seconds old: {early}"
        );

        tokio::time::sleep(
            (crate::sync::LAG + chrono::TimeDelta::milliseconds(200))
                .to_std()
                .unwrap(),
        )
        .await;
        let sams = pull(sam.clone(), String::new()).await;
        let kims = pull(kim.clone(), String::new()).await;

        let seen = &of(&sams, "observation")[0];
        assert_eq!(seen["op"], "upsert");
        assert_eq!(seen["entity_pk"], RECORD_ID);
        assert_eq!(
            seen["row"]["payload"]["notes"], "tippy on the ramp",
            "Sam's own team's note"
        );
        let theirs = &of(&kims, "observation")[0]["row"]["payload"];
        assert!(
            theirs.get("notes").is_none(),
            "not Kim's team's note: {theirs}"
        );
        assert_eq!(theirs["launched"], 9, "the numbers are shared");
        assert_eq!(theirs["robot_status"], "played");

        assert_eq!(of(&sams, "pick_list_entry").len(), 1);
        assert!(
            of(&kims, "pick_list_entry").is_empty(),
            "10101's list is 10101's"
        );
        assert_eq!(
            sams["changes_cursor"], kims["changes_cursor"],
            "the cursor moves past what Kim may not see"
        );

        // A deletion is a change like any other.
        state
            .repo
            .with(|c| c.execute("DELETE FROM observations", []))
            .unwrap();
        tokio::time::sleep(
            (crate::sync::LAG + chrono::TimeDelta::milliseconds(200))
                .to_std()
                .unwrap(),
        )
        .await;
        let cursor = sams["changes_cursor"].as_i64().unwrap();
        let after = pull(sam.clone(), format!("changes={cursor}")).await;
        let changes = after["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 1, "{after}");
        assert_eq!(changes[0]["op"], "delete");
        assert_eq!(changes[0]["entity_pk"], RECORD_ID);
        assert!(changes[0]["row"].is_null());

        // The upstream stream, by its own cursor.
        state
            .repo
            .append_upstream(&tt_repo::NewUpstream {
                api: "tba".into(),
                path: "/event/2026now/rankings".into(),
                etag: None,
                body: "{}".into(),
                fetched_at: chrono::Utc::now(),
                via: "pi".into(),
            })
            .await
            .unwrap();
        let both = pull(kim, format!("changes={cursor}&upstream=0")).await;
        assert_eq!(both["upstream"][0]["path"], "/event/2026now/rankings");
        assert!(both["upstream_cursor"].as_i64().unwrap() > 0);
    }

    /// Read an SSE body for up to `wait`, or until `until` appears.
    async fn sse_for(response: Response, wait: std::time::Duration, until: &str) -> String {
        use futures_util::StreamExt;
        let mut frames = response.into_body().into_data_stream();
        let mut seen = String::new();
        let deadline = tokio::time::Instant::now() + wait;
        while !seen.contains(until) {
            match tokio::time::timeout_at(deadline, frames.next()).await {
                Ok(Some(Ok(bytes))) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                _ => break,
            }
        }
        seen
    }

    #[tokio::test]
    async fn the_live_stream_pushes_changes_without_other_teams_notes_and_resumes() {
        // S8. Sam (10101) scouts 254 with a note; Kim (254) is listening.
        let (state, sam) = scouting().await;
        let response = post(
            &state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&team_number=254&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let kim = session_cookie_from(&response).expect("kim");
        post(
            &state,
            "/api/submission?event=2026now",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&sam),
        )
        .await;
        tokio::time::sleep(
            (crate::sync::LAG + chrono::TimeDelta::milliseconds(200))
                .to_std()
                .unwrap(),
        )
        .await;

        let wait = std::time::Duration::from_secs(5);
        let live = get(&state, "/api/sync/stream", Some(&kim)).await;
        assert_eq!(live.headers()[header::CONTENT_TYPE], "text/event-stream");
        let seen = sse_for(live, wait, "event: change").await;
        assert!(seen.contains("event: change"), "{seen}");
        assert!(seen.contains(RECORD_ID));
        assert!(seen.contains(r#""launched":9"#), "the numbers are shared");
        assert!(!seen.contains("tippy"), "not Kim's team's note: {seen}");

        // A reconnect names the last id it saw, and is not sent it again.
        let id = seen
            .lines()
            .find_map(|l| l.strip_prefix("id: "))
            .expect("an id")
            .to_string();
        let mut request = Request::builder().uri("/api/sync/stream");
        request = request
            .header(header::COOKIE, kim.as_str())
            .header("last-event-id", id.as_str());
        let resumed = router(state.clone())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let again = sse_for(
            resumed,
            std::time::Duration::from_millis(1500),
            "event: change",
        )
        .await;
        assert!(!again.contains("event: change"), "{again}");

        // Sam's own stream carries the note.
        let own = sse_for(
            get(&state, "/api/sync/stream", Some(&sam)).await,
            wait,
            "tippy",
        )
        .await;
        assert!(own.contains("tippy on the ramp"), "{own}");
    }

    #[tokio::test]
    async fn the_grid_and_the_scouts_page_listen_for_assignment_changes_from_now_on() {
        // S9. Sam (user 1) is assigned 254 in Q2.
        let (state, sam) = scouting().await;
        state
            .repo
            .with(|c| {
                c.execute(
                    "INSERT INTO scout_assignments (match_key, team_number, event_key, scouter_id, \
             created_at, updated_at) VALUES ('2026now_qm2', 254, '2026now', 1, 'x', 'x')",
                    [],
                )
            })
            .unwrap();
        let (heads, _) = state.repo.log_heads().await.unwrap();
        assert!(heads > 0, "the insert was logged");

        let grid =
            text(get(&state, "/lead-scout/assignments?event=2026now", Some(&sam)).await).await;
        assert!(
            grid.contains(r#"id="2026now_qm2:254""#),
            "cells are addressable by entity_pk"
        );
        assert!(
            grid.contains(&format!(r#"data-stream="/api/sync/stream?changes={heads}"#)),
            "from now on, not the history"
        );
        assert!(grid.contains("/static/js/grid-live.js"));
        let editing = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now&edit=2026now_qm2",
                Some(&sam),
            )
            .await,
        )
        .await;
        assert!(
            editing.contains("data-inplace"),
            "the editor saves in place"
        );

        let scout = text(get(&state, "/submission?event=2026now", Some(&sam)).await).await;
        assert!(
            scout.contains("You are scouting"),
            "following the assignment"
        );
        let watch = scout
            .split(r#"data-watch=""#)
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("a watch")
            .replace("&#34;", "\"")
            .replace("&quot;", "\"")
            .replace("&#38;", "&")
            .replace("&amp;", "&");
        let watch: serde_json::Value = serde_json::from_str(&watch).expect(&watch);
        assert_eq!(watch["current"], "2026now_qm2:254");
        assert_eq!(watch["user"], 1);
        assert_eq!(watch["labels"]["2026now_qm2"], "Q2");
        assert!(scout.contains("/static/js/assignment-watch.js"));
    }

    #[tokio::test]
    async fn the_scouts_whole_list_is_on_the_page_and_ready_to_keep_on_the_device() {
        // C8. Sam (user 1) has 254 in Q2 and 10101 in Q3 to come, and 254 in
        // Q1, which was played without them recording it.
        let (state, sam) = scouting().await;
        seed_match(&state, 3, false).await;
        for (number, team) in [(1, 254), (2, 254), (3, 10101)] {
            state.repo.with(|c| c.execute("INSERT INTO scout_assignments (match_key, team_number, event_key, scouter_id, \
                 created_at, updated_at) VALUES (?, ?, '2026now', 1, 'x', 'x')", (format!("2026now_qm{number}"), team)))
            .unwrap();
        }

        let scout = text(get(&state, "/submission?event=2026now", Some(&sam)).await).await;
        let list = scout
            .split(r#"id="my-assignments""#)
            .nth(1)
            .expect("the list")
            .split("</section>")
            .next()
            .unwrap();
        let q2 = list.find("Q2 · Red 2").expect("Q2");
        let q3 = list.find("Q3 · Red 1").expect("Q3");
        assert!(q2 < q3, "in playing order: {list}");
        assert!(
            list.contains(
                r#"href="/submission?event=2026now&#38;match=2026now_qm3&#38;team=10101""#
            ),
            "each row opens its robot: {list}"
        );
        assert_eq!(
            list.matches(r#"aria-current="true""#).count(),
            1,
            "Q2 is on screen"
        );
        assert!(!list.contains("Q1"), "played: under Still to record");

        let kept = scout
            .split(r#"data-agenda=""#)
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("data to keep")
            .replace("&#34;", "\"")
            .replace("&quot;", "\"")
            .replace("&#38;", "&")
            .replace("&amp;", "&")
            .replace("&#39;", "'");
        let kept: serde_json::Value = serde_json::from_str(&kept).expect(&kept);
        assert_eq!(kept["user"], 1);
        assert_eq!(kept["scout"], "Sam");
        assert_eq!(kept["event"], "2026now");
        assert_eq!(kept["upcoming"][0]["label"], "Q2");
        assert_eq!(kept["upcoming"][0]["team"], 254);
        assert_eq!(kept["upcoming"][1]["station"], "Red 1");
        assert_eq!(kept["missed"][0]["label"], "Q1");
        assert_eq!(
            kept["pks"],
            serde_json::json!(["2026now_qm2:254", "2026now_qm3:10101", "2026now_qm1:254"])
        );
        assert!(scout.contains(r#"src="/static/js/agenda.js""#));

        // Nothing assigned: an empty list to keep, replacing an older one.
        state
            .repo
            .with(|c| c.execute("DELETE FROM scout_assignments", []))
            .unwrap();
        let scout = text(get(&state, "/submission?event=2026now", Some(&sam)).await).await;
        assert!(!scout.contains(r#"id="my-assignments""#));
        assert!(scout.contains("data-agenda="));
    }

    #[tokio::test]
    async fn a_tablets_clock_is_measured_by_heartbeat_and_flagged_when_a_minute_out() {
        // S12. The scouting helper's tablet has checked in once already.
        let (state, cookies) = scouting().await;
        let reply = text(post(&state, "/api/device/heartbeat", "", Some(&cookies)).await).await;
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        let server_ms = reply["server_ms"].as_i64().expect("the server's time");
        assert!((chrono::Utc::now().timestamp_millis() - server_ms).abs() < 5_000);

        // A slow round trip is not trusted.
        post(
            &state,
            "/api/device/heartbeat?offset_ms=-240000&rtt_ms=30000",
            "",
            Some(&cookies),
        )
        .await;
        let grid = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(!grid.contains("clock "), "{grid}");

        post(
            &state,
            "/api/device/heartbeat?offset_ms=-240000&rtt_ms=80",
            "",
            Some(&cookies),
        )
        .await;
        let grid = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(
            grid.contains(r#"<span class="badge badge-amber" title="Timestamps from this tablet will be wrong. Set its clock to automatic.">clock 4 min ahead</span>"#),
            "{grid}"
        );

        post(
            &state,
            "/api/device/heartbeat?offset_ms=1500&rtt_ms=80",
            "",
            Some(&cookies),
        )
        .await;
        let grid = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(grid.contains(r#"<span class="muted">· clock 1 s behind</span>"#));
    }

    #[tokio::test]
    async fn a_pull_sends_only_the_events_subscribed_to() {
        // S3.
        let (state, sam) = scouting().await;
        post(
            &state,
            "/api/submission?event=2026now",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&sam),
        )
        .await;
        tokio::time::sleep(
            (crate::sync::LAG + chrono::TimeDelta::milliseconds(200))
                .to_std()
                .unwrap(),
        )
        .await;
        let pull = |query: &'static str| {
            let (state, sam) = (state.clone(), sam.clone());
            async move {
                let body =
                    text(get(&state, &format!("/api/sync/pull?{query}"), Some(&sam)).await).await;
                serde_json::from_str::<serde_json::Value>(&body).expect("json")
            }
        };
        let elsewhere = pull("event=2026else").await;
        let here = pull("event=2026now").await;
        let has = |v: &serde_json::Value| {
            v["changes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["entity_pk"] == RECORD_ID)
        };
        assert!(!has(&elsewhere), "{elsewhere}");
        assert!(has(&here));
        assert_eq!(
            elsewhere["changes_cursor"], here["changes_cursor"],
            "past it all the same"
        );
    }

    async fn observations(state: &AppState) -> i64 {
        state
            .repo
            .with(|c| c.query_row("SELECT COUNT(*) FROM observations", [], |row| row.get(0)))
            .expect("count")
    }

    #[tokio::test]
    async fn scouting_waits_for_a_match_schedule() {
        let state = migrated_state().await;
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[10101]).await;
        let cookie = signed_up(&state).await;

        let body = text(get(&state, "/submission", Some(&cookie)).await).await;
        assert!(body.contains("This Weekend has no match schedule yet."));
        assert!(!body.contains("match-picker"));
    }

    #[tokio::test]
    async fn the_scouting_page_opens_on_the_next_unplayed_match() {
        let (state, cookies) = scouting().await;
        let body = text(get(&state, "/submission", Some(&cookies)).await).await;

        assert!(
            body.contains(r#"<option value="2026now_qm2" selected>"#),
            "opens on Q2, said once by the match picker: {body}"
        );
        assert!(body.contains(r#"<option value="2026now_qm1">Q1 · played</option>"#));
        assert!(
            body.contains(r#"href="/submission?event=2026now&#38;match=2026now_qm2&#38;team=254""#),
            "each robot is a link to its form"
        );
        assert!(!body.contains("scout-form"), "no robot chosen yet");
    }

    #[tokio::test]
    async fn choosing_a_robot_opens_the_season_form() {
        let (state, cookies) = scouting().await;
        let body = text(
            get(
                &state,
                "/submission?event=2026now&match=2026now_qm2&team=254",
                Some(&cookies),
            )
            .await,
        )
        .await;

        assert!(body.contains("Q2 · Team 254 · Red 2"), "{body}");
        assert!(body.contains("Team 254"), "the roster's name for it");
        for field in state.season.fields() {
            assert!(
                body.contains(&format!(r#"name="f.{}""#, field.key)),
                "{}",
                field.key
            );
        }
        assert!(body.contains(r#"action="/api/submission?event=2026now""#));
        assert!(body.contains(r#"name="record_id" value="0"#), "a v7 id");
    }

    #[tokio::test]
    async fn a_form_names_its_draft_and_a_confirmed_save_names_the_one_to_drop() {
        // C3: draft.js keeps unsaved answers under the form's key, and drops
        // the saved one's. One scout, event, match, robot, and form version.
        let (state, cookies) = scouting().await;
        let key = format!(
            "tt-draft:v1:1:2026now:2026now_qm2:254:{}",
            state.season.version
        );

        let form = text(
            get(
                &state,
                "/submission?event=2026now&match=2026now_qm2&team=254",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(form.contains(&format!(r#"data-draft="{key}""#)), "{form}");
        assert!(!form.contains("data-draft-posted"), "nothing posted yet");
        assert!(form.contains("/static/js/draft.js"));
        // C13: the outbox holds what the form cannot send, says so here,
        // and the chip has a held state for the script to count into.
        assert!(form.contains(r#"<script src="/static/js/outbox.js" data-user="1""#));
        assert!(form.contains(r#"<div id="outbox""#));
        assert!(
            form.contains(r#"data-link="held" data-label="Offline · {n} held""#),
            "{form}"
        );
        let script = text(get(&state, "/static/js/outbox.js", None).await).await;
        assert!(script.contains(r#""/api/sync/push?schema=""#));
        assert!(script.contains("tt-outbox:v1:"));
        assert!(!script.contains("serviceWorker") && !script.contains("isSecureContext"));

        let bad = text(
            post(
                &state,
                "/api/submission?event=2026now",
                &observation_form(254, RECORD_ID, ""),
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(
            bad.contains("data-draft-posted"),
            "the posted answers win over a draft"
        );

        post(
            &state,
            "/api/submission?event=2026now",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&cookies),
        )
        .await;
        let saved = text(
            get(
                &state,
                "/submission?event=2026now&match=2026now_qm2&saved=254",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(
            saved.contains(&format!(r#"data-draft-clear="{key}""#)),
            "{saved}"
        );

        let claimed = text(
            get(
                &state,
                "/submission?event=2026now&match=2026now_qm2&saved=10101",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(
            !claimed.contains("data-draft-clear"),
            "not saved, so nothing to drop"
        );
    }

    #[tokio::test]
    async fn a_saved_observation_is_pending_review_with_who_where_and_when() {
        let (state, cookies) = scouting().await;
        let response = post(
            &state,
            "/api/submission?event=2026now",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&cookies),
        )
        .await;

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let next = response.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(
            next,
            "/submission?event=2026now&match=2026now_qm2&saved=254"
        );

        type Stored = (
            String,
            String,
            String,
            String,
            i64,
            Option<i64>,
            Option<i64>,
            Option<i32>,
            String,
        );
        let (record_id, event_key, alliance, payload, schema, scouter, device, team, review): Stored =
            state
                .repo
                .with(|c| {
                    c.query_row(
                        "SELECT client_record_id, event_key, alliance, payload, schema_version, \
                                scouter_id, device_id, submitting_team, review_state \
                         FROM observations",
                        [],
                        |row| row.try_into(),
                    )
                })
                .expect("one row");
        assert_eq!(record_id, RECORD_ID);
        assert_eq!(event_key, "2026now");
        assert_eq!(alliance, "red", "read off the match");
        assert_eq!(
            payload,
            r#"{"auto_flower_pollen_pickup":false,"auto_launched":0,"auto_leave":false,"auto_park":false,"fouls_observed":0,"launched":9,"notes":"tippy on the ramp","robot_status":"played","teleop_park":true}"#,
            "untouched counters are zeros and unticked boxes are noes"
        );
        assert_eq!(schema, state.season.version);
        assert_eq!(scouter, Some(1));
        assert!(device.is_some(), "the tablet");
        assert_eq!(team, Some(10101), "resolved at write time (L7)");
        assert_eq!(review, "pending");

        let confirmation = text(get(&state, &next, Some(&cookies)).await).await;
        assert!(confirmation.contains("Saved team 254 in Q2."));
        assert!(confirmation.contains("Recorded"));
    }

    #[tokio::test]
    async fn a_double_tapped_save_stores_one_observation() {
        let (state, cookies) = scouting().await;
        for _ in 0..2 {
            let response = post(
                &state,
                "/api/submission",
                &observation_form(254, RECORD_ID, GOOD_ANSWERS),
                Some(&cookies),
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
        }
        assert_eq!(observations(&state).await, 1);
    }

    #[tokio::test]
    async fn a_form_with_mistakes_comes_back_with_the_answers_in_it() {
        let (state, cookies) = scouting().await;
        let response = post(
            &state,
            "/api/submission",
            &observation_form(254, RECORD_ID, "f.launched=9o&f.notes=tippy+on+the+ramp"),
            Some(&cookies),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;
        assert!(body.contains("Not saved yet."));
        assert!(
            body.contains("Choose one."),
            "starting position is required"
        );
        assert!(body.contains("Enter a whole number."));
        assert!(body.contains(r#"value="9o""#));
        assert!(body.contains("tippy on the ramp</textarea>"));
        assert!(
            body.contains(&format!(r#"name="record_id" value="{RECORD_ID}""#)),
            "the same id, so fixing and resaving cannot store it twice"
        );
        assert_eq!(observations(&state).await, 0);
    }

    #[tokio::test]
    async fn a_second_observation_of_one_robot_is_refused_and_says_why() {
        let (state, cookies) = scouting().await;
        post(
            &state,
            "/api/submission",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&cookies),
        )
        .await;

        let other_id = "0191f7ac-1234-7000-8000-000000000002";
        let body = text(
            post(
                &state,
                "/api/submission",
                &observation_form(254, other_id, GOOD_ANSWERS),
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(body.contains("Not saved: each scout keeps one observation per robot per match."));
        assert!(body.contains("You have already recorded team 254 in Q2."));
        assert!(!body.contains("scout-form"));
        assert_eq!(observations(&state).await, 1);

        // Choosing the robot again says so up front, before any typing.
        let body = text(
            get(
                &state,
                "/submission?event=2026now&match=2026now_qm2&team=254",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(body.contains("You have already recorded team 254 in Q2."));
        assert!(!body.contains("scout-form"));
    }

    #[tokio::test]
    async fn the_robot_must_be_in_the_match() {
        let (state, cookies) = scouting().await;
        let body = text(
            post(
                &state,
                "/api/submission",
                &observation_form(9999, RECORD_ID, GOOD_ANSWERS),
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(body.contains("Not saved: pick the robot you watched from this match."));
        assert!(body.contains("Team 9999 is not in Q2."));
        assert_eq!(observations(&state).await, 0);
    }

    #[tokio::test]
    async fn a_match_that_is_not_scheduled_is_refused() {
        let (state, cookies) = scouting().await;
        let body = text(
            post(
                &state,
                "/api/submission",
                &format!("match=2026now_qm99&team=254&record_id={RECORD_ID}&{GOOD_ANSWERS}"),
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(body.contains("Not saved: that match is not on the schedule."));
        assert_eq!(observations(&state).await, 0);
    }

    #[tokio::test]
    async fn a_robot_the_roster_has_not_synced_can_be_scouted() {
        // Team 2 is in the TBA schedule but not yet in any FIRST roster.
        let (state, cookies) = scouting().await;
        let response = post(
            &state,
            "/api/submission",
            &observation_form(2, RECORD_ID, GOOD_ANSWERS),
            Some(&cookies),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(observations(&state).await, 1);
    }

    #[tokio::test]
    async fn a_saved_link_confirms_nothing_that_was_not_saved() {
        let (state, cookies) = scouting().await;
        let body = text(
            get(
                &state,
                "/submission?event=2026now&match=2026now_qm2&saved=254",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(!body.contains("Saved team"));
    }

    #[tokio::test]
    async fn only_a_signed_in_scout_can_save() {
        let (state, _) = scouting().await;
        let response = post(
            &state,
            "/api/submission",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/sign-in");
        assert_eq!(observations(&state).await, 0);
    }

    // ── Assignment grid (L1) ────────────────────────────────────────────────

    /// Assign `team` in `2026now_qm{number}` to a scout or a tablet.
    async fn assign(
        state: &AppState,
        number: i32,
        team: i32,
        scouter: Option<i64>,
        device: Option<i64>,
    ) {
        let now = chrono::Utc::now().to_rfc3339();
        state.repo.with(|c| c.execute("INSERT INTO scout_assignments \
                 (match_key, team_number, event_key, scouter_id, device_id, created_at, updated_at) \
             VALUES (?, ?, '2026now', ?, ?, ?, ?)", (format!("2026now_qm{number}"), team, scouter, device, &now, &now)))
        .expect("assign");
    }

    #[tokio::test]
    async fn the_assignment_grid_shows_who_watches_each_robot() {
        let (state, admin) = scouting().await;
        // Sam (the admin, user 1) on 254 and Sam's tablet (device 1) on 10101.
        assign(&state, 2, 254, Some(1), None).await;
        assign(&state, 2, 10101, None, Some(1)).await;

        let response = get(&state, "/lead-scout/assignments", Some(&admin)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;

        assert!(
            body.contains("<h1>Assignments</h1>"),
            "the event is in the header, not repeated"
        );
        assert!(body.contains("<strong>2 of 4</strong> robots in upcoming matches"));
        // FTC: two a side, so the header and every row stop at 2.
        assert!(body.contains(r#"class="blue">Blue 2</th>"#), "{body}");
        assert!(!body.contains("Red 3") && !body.contains("Blue 3"));
        assert!(body.contains(r#"style="--alliance-size: 2""#));
        let q2 = &body[body.find(r#"id="2026now_qm2""#).expect("Q2 row")..];
        let q2 = &q2[..q2.find("</tr>").unwrap()];
        assert!(q2.contains("Device 0191f7ac"), "an unnamed tablet: {q2}");
        assert!(q2.contains(r#"<span class="slot-kind">tablet</span>"#));
        assert!(q2.contains(">Sam<"));
        assert!(q2.contains(r#"<span class="slot-name">Team 254</span>"#));
        // The two robots nobody has.
        assert_eq!(q2.matches("Unassigned").count(), 2);

        // Q1 is played: still listed, folded away below.
        let played = body.find(r#"id="played""#).expect("played section");
        assert!(body.find(r#"id="2026now_qm1""#).unwrap() > played);
    }

    #[tokio::test]
    async fn the_grid_waits_for_a_match_schedule() {
        let state = migrated_state().await;
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[10101]).await;
        let admin = signed_up(&state).await;

        let body = text(get(&state, "/lead-scout/assignments", Some(&admin)).await).await;
        assert!(body.contains("This Weekend has no match schedule yet."));
        assert!(!body.contains("<table"));
    }

    #[tokio::test]
    async fn the_grid_is_one_tap_from_the_lead_scout_page_and_keeps_the_event() {
        let (state, admin) = scouting().await;
        let body = text(get(&state, "/lead-scout?event=2026now", Some(&admin)).await).await;
        assert!(body.contains(r#"href="/lead-scout/assignments?event=2026now""#));

        let grid = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(
            grid.contains(r#"href="/lead-scout?event=2026now""#),
            "and back"
        );
    }

    // ── Changing assignments (L2) ───────────────────────────────────────────

    async fn stored_assignments(state: &AppState) -> Vec<(String, i32, Option<i64>, Option<i64>)> {
        state
            .repo
            .with(|c| {
                c.prepare(
                    "SELECT match_key, team_number, scouter_id, device_id FROM scout_assignments \
             ORDER BY match_key, team_number",
                )?
                .query_map([], |row| row.try_into())?
                .collect()
            })
            .expect("assignments")
    }

    /// A second scout, Kim (user 2), who has not been seen.
    async fn with_kim(state: &AppState) -> String {
        let response = post(
            state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        session_cookie_from(&response).expect("session")
    }

    fn location(response: &Response) -> &str {
        response.headers()[header::LOCATION].to_str().unwrap()
    }

    #[tokio::test]
    async fn a_signed_in_heartbeat_marks_the_scout_present_and_names_the_tablets_user() {
        let (state, _) = scouting().await;
        let scouts = state.repo.list_scouts().await.expect("scouts");
        assert!(scouts[0].is_online(chrono::Utc::now(), tt_repo::DEVICE_ONLINE_WINDOW));

        let devices = state.repo.list_devices().await.expect("devices");
        assert_eq!(devices[0].last_user_id, Some(scouts[0].id));

        // An anonymous heartbeat from the same tablet: nobody is on it now.
        post(&state, "/api/device/heartbeat", "", Some(DEVICE)).await;
        let devices = state.repo.list_devices().await.expect("devices");
        assert_eq!(devices[0].last_user_id, None);
    }

    #[tokio::test]
    async fn a_lead_assigns_a_match_and_lands_back_on_its_row() {
        let (state, admin) = scouting().await;
        let response = post(
            &state,
            "/api/assignments/match?event=2026now",
            "match=2026now_qm2&a.254=u%3A1&a.10101=d%3A1&a.1=&then=stay",
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            location(&response),
            "/lead-scout/assignments?event=2026now&done=saved&match=2026now_qm2#2026now_qm2"
        );
        assert_eq!(
            stored_assignments(&state).await,
            [
                ("2026now_qm2".into(), 254, Some(1), None),
                ("2026now_qm2".into(), 10101, None, Some(1)),
            ]
        );

        let body = text(get(&state, location(&response), Some(&admin)).await).await;
        assert!(body.contains("Saved Q2."));
        assert!(body.contains("<strong>2 of 4</strong>"));
    }

    #[tokio::test]
    async fn save_and_next_opens_the_following_match() {
        let (state, admin) = scouting().await;
        let response = post(
            &state,
            "/api/assignments/match?event=2026now",
            "match=2026now_qm1&a.254=u%3A1&then=next",
            Some(&admin),
        )
        .await;
        assert_eq!(
            location(&response),
            "/lead-scout/assignments?event=2026now&edit=2026now_qm2&done=saved&match=2026now_qm1#edit"
        );

        let body = text(get(&state, location(&response), Some(&admin)).await).await;
        assert!(body.contains("Saved Q1."));
        assert!(body.contains(r#"<section class="card" id="edit">"#));
        assert!(body.contains("Assign Q2"));
        assert!(body.contains(r#"<select class="form-select" id="a.254" name="a.254">"#));
    }

    #[tokio::test]
    async fn the_editor_shows_who_has_each_robot_and_blank_takes_it_away() {
        let (state, admin) = scouting().await;
        post(
            &state,
            "/api/assignments/match",
            "match=2026now_qm2&a.254=u%3A1",
            Some(&admin),
        )
        .await;

        let body = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now&edit=2026now_qm2",
                Some(&admin),
            )
            .await,
        )
        .await;
        let select = &body[body.find(r#"name="a.254""#).unwrap()..];
        let select = &select[..select.find("</select>").unwrap()];
        assert!(
            select.contains(r#"<option value="u:1" selected>Sam · online</option>"#),
            "{select}"
        );
        assert!(select.contains("(tablet)"));

        post(
            &state,
            "/api/assignments/match",
            "match=2026now_qm2&a.254=",
            Some(&admin),
        )
        .await;
        assert!(stored_assignments(&state).await.is_empty());
    }

    #[tokio::test]
    async fn one_person_on_two_robots_in_a_match_is_refused_with_the_picks_kept() {
        let (state, admin) = scouting().await;
        let response = post(
            &state,
            "/api/assignments/match?event=2026now",
            "match=2026now_qm2&a.254=u%3A1&a.10101=u%3A1",
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;

        assert!(body.contains("Sam is down for two robots in Q2."), "{body}");
        assert!(stored_assignments(&state).await.is_empty());
        let select = &body[body.find(r#"name="a.10101""#).unwrap()..];
        assert!(
            select[..select.find("</select>").unwrap()].contains(r#"value="u:1" selected"#),
            "the editor comes back with what was picked"
        );
    }

    #[tokio::test]
    async fn an_assignee_that_does_not_exist_is_refused() {
        let (state, admin) = scouting().await;
        let body = text(
            post(
                &state,
                "/api/assignments/match",
                "match=2026now_qm2&a.254=u%3A99",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(body.contains("Team 254: that scout or tablet no longer exists."));
        assert!(stored_assignments(&state).await.is_empty());
    }

    #[tokio::test]
    async fn saving_a_match_drops_an_assignment_the_schedule_moved_away_from() {
        let (state, admin) = scouting().await;
        // Team 254 is assigned, then TBA swaps a surrogate into its slot.
        assign(&state, 2, 254, Some(1), None).await;
        state
            .repo
            .with(|c| {
                c.execute(
                    "UPDATE matches SET red2 = 9999 WHERE tba_key = '2026now_qm2'",
                    [],
                )
            })
            .expect("reschedule");
        let body = text(get(&state, "/lead-scout/assignments", Some(&admin)).await).await;
        assert!(body.contains("Open the match and save it to drop them."));

        post(
            &state,
            "/api/assignments/match",
            "match=2026now_qm2&a.1=u%3A1",
            Some(&admin),
        )
        .await;
        assert_eq!(
            stored_assignments(&state).await,
            [("2026now_qm2".into(), 1, Some(1), None)],
            "team 1 saved, and 254 -- no longer in the match -- dropped"
        );
    }

    #[tokio::test]
    async fn a_robot_that_is_not_in_the_match_is_ignored() {
        let (state, admin) = scouting().await;
        post(
            &state,
            "/api/assignments/match",
            "match=2026now_qm2&a.9999=u%3A1",
            Some(&admin),
        )
        .await;
        assert!(stored_assignments(&state).await.is_empty());
    }

    #[tokio::test]
    async fn auto_distribute_fills_unplayed_matches_one_robot_per_person() {
        let (state, admin) = scouting().await;
        with_kim(&state).await;

        // Before: the online admin is ticked, Kim (never seen) and the tablet are not.
        let body = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(body.contains(r#"name="assignee" value="u:1" checked"#));
        assert!(body.contains(r#"name="assignee" value="u:2">"#));
        assert!(body.contains(r#"name="assignee" value="d:1">"#));

        let response = post(
            &state,
            "/api/assignments/auto?event=2026now",
            "assignee=u%3A1&assignee=u%3A2&matches=",
            Some(&admin),
        )
        .await;
        assert_eq!(
            location(&response),
            "/lead-scout/assignments?event=2026now&done=auto&n=2#upcoming"
        );
        // Q1 is played and left alone; in Q2, one robot each.
        let stored = stored_assignments(&state).await;
        assert_eq!(stored.len(), 2);
        assert!(stored.iter().all(|a| a.0 == "2026now_qm2"));
        assert_ne!(stored[0].2, stored[1].2);

        let body = text(get(&state, location(&response), Some(&admin)).await).await;
        assert!(body.contains("Handed out 2 robots."));
    }

    #[tokio::test]
    async fn rotation_suggests_a_lighter_scout_and_one_tap_moves_the_robot() {
        // L13. Sam has 254 in all five matches; Kim has one robot, in Q5.
        let (state, admin) = scouting().await;
        with_kim(&state).await;
        for n in 3..=5 {
            seed_match(&state, n, false).await;
        }
        for n in 1..=5 {
            assign(&state, n, 254, Some(1), None).await;
        }
        assign(&state, 5, 10101, Some(2), None).await;

        let body = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(
            body.contains("Sam has 5 matches at this event; Kim has 1."),
            "{body}"
        );
        assert!(body.contains(r#"<input type="hidden" name="match" value="2026now_qm2">"#));
        assert!(body.contains(r#"<input type="hidden" name="a.254" value="u:2">"#));
        assert!(body.contains("Give Q2 · 254 to Kim</button>"));

        // The button posts the one robot; the rest of Q2 is left as it was.
        let response = post(
            &state,
            "/api/assignments/match?event=2026now",
            "match=2026now_qm2&a.254=u%3A2",
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let stored = stored_assignments(&state).await;
        assert!(stored.contains(&("2026now_qm2".into(), 254, Some(2), None)));
        assert_eq!(stored.len(), 6);
    }

    #[tokio::test]
    async fn a_one_robot_post_cannot_double_up_someone_already_in_the_match() {
        let (state, admin) = scouting().await;
        with_kim(&state).await;
        assign(&state, 2, 10101, Some(2), None).await;

        let body = text(
            post(
                &state,
                "/api/assignments/match?event=2026now",
                "match=2026now_qm2&a.254=u%3A2",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(body.contains("Kim is down for two robots in Q2."), "{body}");
        assert_eq!(stored_assignments(&state).await.len(), 1);
    }

    #[tokio::test]
    async fn auto_distribute_needs_somebody_ticked_and_a_sensible_count() {
        let (state, admin) = scouting().await;
        for (form, says) in [
            ("matches=", "tick at least one scout or tablet"),
            ("assignee=u%3A99", "tick at least one scout or tablet"),
            ("assignee=u%3A1&matches=0", "whole number above zero"),
        ] {
            let body = text(
                post(
                    &state,
                    "/api/assignments/auto?event=2026now",
                    form,
                    Some(&admin),
                )
                .await,
            )
            .await;
            assert!(body.contains(says), "{form}");
        }
        assert!(stored_assignments(&state).await.is_empty());
    }

    #[tokio::test]
    async fn clearing_a_match_or_everything() {
        let (state, admin) = scouting().await;
        for m in ["2026now_qm1", "2026now_qm2"] {
            post(
                &state,
                "/api/assignments/match",
                &format!("match={m}&a.254=u%3A1"),
                Some(&admin),
            )
            .await;
        }

        let response = post(
            &state,
            "/api/assignments/clear-match?event=2026now",
            "match=2026now_qm2",
            Some(&admin),
        )
        .await;
        assert!(location(&response).contains("done=cleared-match&match=2026now_qm2"));
        assert_eq!(stored_assignments(&state).await.len(), 1);

        // Without the box ticked, nothing goes.
        let body = text(
            post(
                &state,
                "/api/assignments/clear?event=2026now",
                "",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(body.contains("Tick the box to confirm first."));
        assert_eq!(stored_assignments(&state).await.len(), 1);

        let response = post(
            &state,
            "/api/assignments/clear?event=2026now",
            "confirm=yes",
            Some(&admin),
        )
        .await;
        assert!(location(&response).contains("done=cleared&n=1"));
        assert!(stored_assignments(&state).await.is_empty());
    }

    #[tokio::test]
    async fn a_tablet_can_be_named_and_unnamed() {
        let (state, admin) = scouting().await;
        let response = post(
            &state,
            "/api/devices/1/rename?event=2026now",
            "name=++Stands+Left++",
            Some(&admin),
        )
        .await;
        assert!(location(&response).ends_with("done=renamed#tablets"));

        let body = text(get(&state, location(&response), Some(&admin)).await).await;
        assert!(body.contains("Tablet renamed."));
        assert!(body.contains("<strong>Stands Left</strong>"));
        assert!(body.contains("last used by Sam"));
        // T1: and a way to void Sam's sign-ins if the tablet goes missing.
        assert!(body.contains("Sign Sam out everywhere"), "{body}");
        assert!(body.contains(r#"action="/api/users/"#), "{body}");

        post(
            &state,
            "/api/devices/1/rename?event=2026now",
            "name=",
            Some(&admin),
        )
        .await;
        let devices = state.repo.list_devices().await.expect("devices");
        assert_eq!(devices[0].display_name(), "Device 0191f7ac");
    }

    #[tokio::test]
    async fn a_scout_cannot_change_assignments() {
        let (state, _) = scouting().await;
        let kim = with_kim(&state).await;
        for (uri, form) in [
            ("/api/assignments/match", "match=2026now_qm2&a.254=u%3A2"),
            ("/api/assignments/auto?event=2026now", "assignee=u%3A2"),
            ("/api/assignments/clear-match", "match=2026now_qm2"),
            ("/api/assignments/clear?event=2026now", "confirm=yes"),
            ("/api/devices/1/rename?event=2026now", "name=Mine"),
        ] {
            let response = post(&state, uri, form, Some(&kim)).await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{uri}");
            assert_eq!(location(&response), "/", "{uri}");
        }
        assert!(stored_assignments(&state).await.is_empty());
        let devices = state.repo.list_devices().await.expect("devices");
        assert_eq!(devices[0].name, None);
    }

    // ── Typing the rankings in (I14) ────────────────────────────────────────

    async fn stored_rank(state: &AppState, team: i32) -> Option<i32> {
        state
            .repo
            .team_stats("2026now", team)
            .await
            .expect("stats")
            .and_then(|s| s.rank)
    }

    #[tokio::test]
    async fn typed_rankings_replace_the_stored_ones_and_show_everywhere() {
        let (state, admin) = scouting().await;
        let synced = tt_core::records::TeamEventStats {
            team_number: 10101,
            event_key: "2026now".into(),
            rank: Some(1),
            opr: Some(40.0),
            ..Default::default()
        };
        state
            .repo
            .upsert_team_stats(&synced, chrono::Utc::now())
            .await
            .expect("stats");

        // The box opens on what is stored, ready to correct.
        let body = text(
            get(
                &state,
                "/lead-scout/rankings/enter?event=2026now",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(body.contains(">10101</textarea>"), "{body}");
        assert!(!body.contains("Nothing was saved"), "nothing was sent yet");
        assert!(body.contains("(2 teams at this event)"));

        let response = post(
            &state,
            "/api/rankings/manual?event=2026now",
            "standings=254+3.42+11-1-0%0D%0A10101+2.9",
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            location(&response),
            "/lead-scout/rankings/enter?event=2026now&saved=2"
        );
        assert_eq!(stored_rank(&state, 254).await, Some(1));
        assert_eq!(stored_rank(&state, 10101).await, Some(2));
        let kept = state
            .repo
            .team_stats("2026now", 10101)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(kept.opr, Some(40.0), "OPRs are not on the audience display");

        let body = text(get(&state, location(&response), Some(&admin)).await).await;
        assert!(body.contains("Saved 2 ranks."));
        assert!(
            body.contains(">254 3.42 11-1-0\n10101 2.9</textarea>"),
            "{body}"
        );

        let rankings =
            text(get(&state, "/lead-scout/rankings?event=2026now", Some(&admin)).await).await;
        assert!(
            ranking_row(&rankings, 254).contains("<td class=\"num\" data-label=\"Rank\">1</td>")
        );
    }

    #[tokio::test]
    async fn a_bad_line_saves_nothing_and_keeps_what_was_typed() {
        let (state, admin) = scouting().await;
        let body = text(
            post(
                &state,
                "/api/rankings/manual?event=2026now",
                "standings=254%0D%0A1+10101%0D%0A254",
                Some(&admin),
            )
            .await,
        )
        .await;

        assert!(body.contains("<p>Nothing was saved.</p>"), "{body}");
        assert!(
            body.contains("Line 2: team 1 is not at this event."),
            "{body}"
        );
        assert!(body.contains("Line 3: team 254 is already ranked 1."));
        assert!(body.contains(">254\r\n1 10101\r\n254</textarea>"), "{body}");
        assert!(
            !body.contains("The ranking below is from"),
            "the box is not the stored one"
        );
        assert_eq!(stored_rank(&state, 254).await, None);
    }

    #[tokio::test]
    async fn rankings_are_only_ever_saved_to_the_event_the_form_named() {
        let (state, admin) = scouting().await;
        for uri in [
            "/api/rankings/manual",
            "/api/rankings/manual?event=2026nope",
        ] {
            let body = text(post(&state, uri, "standings=254", Some(&admin)).await).await;
            assert!(body.contains("<p>Nothing was saved.</p>"), "{uri}");
            assert!(body.contains("The event was not recognised."), "{uri}");
        }
        assert_eq!(stored_rank(&state, 254).await, None);
    }

    #[tokio::test]
    async fn a_scout_cannot_type_rankings_in() {
        let (state, _) = scouting().await;
        let kim = with_kim(&state).await;
        let response = post(
            &state,
            "/api/rankings/manual?event=2026now",
            "standings=254",
            Some(&kim),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/");
        let response = get(
            &state,
            "/lead-scout/rankings/enter?event=2026now",
            Some(&kim),
        )
        .await;
        assert_eq!(location(&response), "/");
        assert_eq!(stored_rank(&state, 254).await, None);
    }

    // ── Pick list (U20) ─────────────────────────────────────────────────────

    /// Post one pick list change as the admin (team 10101) and follow it.
    async fn pick(state: &AppState, cookie: &str, change: &str) -> Response {
        post(state, "/api/pick-list?event=2026now", change, Some(cookie)).await
    }

    /// The teams on the page's list, top first.
    fn picked(body: &str) -> Vec<String> {
        body.split("<li id=\"team-")
            .skip(1)
            .map(|rest| rest.split('"').next().unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn a_pick_list_is_built_one_change_at_a_time() {
        let (state, admin) = scouting().await;
        let body = text(get(&state, "/pick-list?event=2026now", Some(&admin)).await).await;
        assert!(body.contains("Nobody yet."), "{body}");
        assert!(
            body.contains("Not on the list · 2"),
            "both roster teams offered"
        );

        let response = pick(&state, &admin, "op=add&team=254").await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/pick-list?event=2026now#team-254");
        pick(&state, &admin, "op=add&team=10101").await;
        pick(&state, &admin, "op=up&team=10101").await;
        pick(&state, &admin, "op=tag&team=10101&tag=green").await;
        pick(&state, &admin, "op=cross&team=254").await;

        let body = text(get(&state, "/pick-list?event=2026now", Some(&admin)).await).await;
        assert_eq!(picked(&body), ["10101", "254"]);
        assert!(body.contains(r#"<span class="pick-tag tag-green">Green</span>"#));
        assert!(body.contains(r#"<li id="team-254" class="pick crossed">"#));
        assert!(body.contains("2 teams · 1 crossed off"));
        assert!(!body.contains("Not on the list ·"), "everyone is on it");

        pick(&state, &admin, "op=move&team=254&place=1").await;
        let response = pick(&state, &admin, "op=remove&team=10101").await;
        assert_eq!(
            location(&response),
            "/pick-list?event=2026now&removed=10101"
        );
        let body = text(get(&state, location(&response), Some(&admin)).await).await;
        assert!(body.contains("Took 10101 off the list."));
        assert_eq!(picked(&body), ["254"]);
    }

    #[tokio::test]
    async fn a_refused_change_says_why_and_keeps_what_was_typed() {
        let (state, admin) = scouting().await;
        let response = pick(&state, &admin, "op=add&team=9999").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;
        assert!(body.contains("Team 9999 is not at this event."), "{body}");
        assert!(body.contains(r#"value="9999""#), "the typed number is kept");

        pick(&state, &admin, "op=add&team=254").await;
        let body = text(pick(&state, &admin, "op=add&team=254").await).await;
        assert!(body.contains("Team 254 is already on the list, at 1."));

        // A change naming no event, or another one, never falls back to the
        // default event's list.
        let body =
            text(post(&state, "/api/pick-list", "op=add&team=10101", Some(&admin)).await).await;
        assert!(body.contains("The event was not recognised. Choose it again."));
        let list = state.repo.pick_list(10101, "2026now").await.unwrap();
        assert_eq!(list.len(), 1);
    }

    #[tokio::test]
    async fn the_list_is_for_leads_and_coaches_and_only_their_team_sees_it() {
        let (state, admin) = scouting().await;
        pick(&state, &admin, "op=add&team=254").await;

        // A scout is sent home, and cannot change the list either.
        let kim = with_kim(&state).await;
        let response = get(&state, "/pick-list?event=2026now", Some(&kim)).await;
        assert_eq!(location(&response), "/");
        let response = pick(&state, &kim, "op=remove&team=254").await;
        assert_eq!(location(&response), "/");
        let nav = text(get(&state, "/?event=2026now", Some(&kim)).await).await;
        assert!(!nav.contains("Pick List"));

        // A coach can, once they have a team -- and sees their own team's list.
        state
            .repo
            .with(|c| c.execute("UPDATE users SET is_coach = 1 WHERE id = 2", []))
            .expect("promote");
        let body = text(get(&state, "/pick-list?event=2026now", Some(&kim)).await).await;
        assert!(body.contains("Your account has no team, and a pick list belongs to a team."));
        assert!(body.contains(r#"href="/pick-list?event=2026now">Pick List</a>"#));

        state
            .repo
            .with(|c| c.execute("UPDATE users SET team_number = 254 WHERE id = 2", []))
            .expect("team");
        let body = text(get(&state, "/pick-list?event=2026now", Some(&kim)).await).await;
        assert!(picked(&body).is_empty(), "team 254's list, not 10101's");
        let response = pick(&state, &kim, "op=add&team=10101").await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            picked(&text(get(&state, "/pick-list?event=2026now", Some(&admin)).await).await),
            ["254"]
        );
    }

    // ── Pick list copies (L14) ──────────────────────────────────────────────

    /// Post an update to the list's document, as a device would.
    async fn send_copy(state: &AppState, cookie: &str, update: Vec<u8>) -> Response {
        let req = Request::builder()
            .method("POST")
            .uri("/api/pick-list/doc?event=2026now")
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::COOKIE, cookie);
        router(state.clone())
            .oneshot(req.body(Body::from(update)).unwrap())
            .await
            .expect("request")
    }

    async fn bytes(response: Response) -> Vec<u8> {
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body")
            .to_vec()
    }

    #[tokio::test]
    async fn a_copy_edited_offline_merges_with_changes_made_meanwhile() {
        use tt_core::picklist::{Edit, PickDoc, Tag};

        let (state, admin) = scouting().await;
        pick(&state, &admin, "op=add&team=254").await;
        pick(&state, &admin, "op=add&team=10101").await;

        // A lead's tablet takes a copy of the list...
        let response = get(&state, "/api/pick-list/doc?event=2026now", Some(&admin)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/octet-stream"
        );
        let mut tablet = PickDoc::load(&bytes(response).await).expect("a document");
        assert_eq!(tablet.entries().len(), 2);

        // ...and, offline, moves 10101 to the top. Meanwhile the coach
        // crosses off 254 on the server.
        let mut offline = tablet
            .apply(&Edit::Up { team: 10101 }, &[])
            .unwrap()
            .unwrap();
        pick(&state, &admin, "op=cross&team=254").await;
        pick(&state, &admin, "op=tag&team=254&tag=red").await;

        // Back online, the tablet sends what it did and gets everything back.
        let response = send_copy(&state, &admin, offline.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        tablet.merge(&bytes(response).await).unwrap();
        let body = text(get(&state, "/pick-list?event=2026now", Some(&admin)).await).await;
        assert_eq!(picked(&body), ["10101", "254"], "the offline move stands");
        assert!(body.contains(r#"<li id="team-254" class="pick crossed">"#));
        let rows = state.repo.pick_list(10101, "2026now").await.unwrap();
        assert_eq!(tablet.entries(), rows, "the tablet has it all too");
        assert_eq!(rows[1].tag, Some(Tag::Red));

        // Sending it again changes nothing; a garbled body is refused.
        offline = bytes(send_copy(&state, &admin, offline).await).await;
        assert_eq!(PickDoc::load(&offline).unwrap().entries(), rows);
        let response = send_copy(&state, &admin, b"not a list".to_vec()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(state.repo.pick_list(10101, "2026now").await.unwrap(), rows);
    }

    #[tokio::test]
    async fn a_copy_is_only_ever_of_the_viewers_own_teams_list() {
        let (state, admin) = scouting().await;
        pick(&state, &admin, "op=add&team=254").await;

        // A scout is sent home.
        let kim = with_kim(&state).await;
        let response = get(&state, "/api/pick-list/doc?event=2026now", Some(&kim)).await;
        assert_eq!(location(&response), "/");

        // A coach on another team gets that team's list, which is empty.
        state
            .repo
            .with(|c| {
                c.execute(
                    "UPDATE users SET is_coach = 1, team_number = 254 WHERE id = 2",
                    [],
                )
            })
            .expect("promote");
        let response = get(&state, "/api/pick-list/doc?event=2026now", Some(&kim)).await;
        let theirs = tt_core::picklist::PickDoc::load(&bytes(response).await).unwrap();
        assert!(theirs.entries().is_empty());

        // An event that is not the one named is not quietly swapped in.
        let response = get(&state, "/api/pick-list/doc?event=2026nope", Some(&admin)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_pick_list_page_watches_the_live_stream() {
        let (state, admin) = scouting().await;
        let (heads, _) = state.repo.log_heads().await.unwrap();
        let body = text(get(&state, "/pick-list?event=2026now", Some(&admin)).await).await;
        assert!(body.contains(&format!(
            r#"data-stream="/api/sync/stream?changes={heads}&"#
        )));
        assert!(body.contains(r#"data-page="/pick-list?event=2026now""#));
        assert!(body.contains("/static/js/pick-live.js"));
        for region in [
            r#"id="pick-rows""#,
            r#"id="pick-not-listed""#,
            r#"id="pick-candidates""#,
        ] {
            assert!(body.contains(region), "{region}");
        }
    }

    // ── Coverage (L6) ───────────────────────────────────────────────────────

    /// Q1 is played: Sam (user 1) was on 254 and recorded it, Kim (user 2) was
    /// on 10101 and did not, and nobody was on team 1.
    async fn after_q1() -> (AppState, String) {
        let (state, admin) = scouting().await;
        with_kim(&state).await;
        assign(&state, 1, 254, Some(1), None).await;
        assign(&state, 1, 10101, Some(2), None).await;
        let form = format!("match=2026now_qm1&team=254&record_id={RECORD_ID}&{GOOD_ANSWERS}");
        let saved = post(&state, "/api/submission", &form, Some(&admin)).await;
        assert_eq!(saved.status(), StatusCode::SEE_OTHER);
        (state, admin)
    }

    #[tokio::test]
    async fn coverage_shows_who_recorded_who_missed_and_what_nobody_watched() {
        let (state, admin) = after_q1().await;
        let body = text(get(&state, "/lead-scout/assignments", Some(&admin)).await).await;

        assert!(body.contains("<strong>1 of 4</strong> in played matches were recorded."));
        assert!(body.contains("Played matches (1) · 3 not scouted"));

        let q1 = &body[body.find(r#"id="2026now_qm1""#).expect("Q1 row")..];
        let q1 = &q1[..q1.find("</tr>").unwrap()];
        let cell = |team: &str| {
            let at = q1
                .find(&format!(r#"<strong class="slot-team">{team}</strong>"#))
                .unwrap();
            let start = q1[..at].rfind("<td").unwrap();
            let end = at + q1[at..].find("</td>").unwrap();
            q1[start..end].to_string()
        };
        assert!(cell("254").contains("slot red recorded") && cell("254").contains(">Recorded<"));
        assert!(cell("10101").contains("slot red missed") && cell("10101").contains(">Missed<"));
        assert!(cell("1").contains(">Not scouted<"));

        let table = &body[body.find(r#"class="data-table coverage cards""#).unwrap()..];
        assert!(table.contains("<th scope=\"row\">Sam <span class=\"badge badge-teal\">online</span></th>\n                    <td data-label=\"Recorded\">1</td>"), "{table}");
        assert!(table.contains("<th scope=\"row\">Kim</th>"));
        assert!(table.contains(r#"<td class="missed" data-label="Missed">1</td>"#));
    }

    /// F9: each team's approved, waiting, assigned, and quals left, from a
    /// schedule of Q1 played and Q2, Q3 to come.
    #[tokio::test]
    async fn team_coverage_counts_approved_and_waiting_but_not_declined() {
        let (state, admin, kim) = two_pending().await;
        seed_match(&state, 3, false).await;
        // Team 1 in Q2 too, then declined. 254 approved; 10101 waits.
        let form = observation_form(1, "0191f7ac-1234-7000-8000-0000000000cc", GOOD_ANSWERS);
        let saved = post(&state, "/api/submission", &form, Some(&admin)).await;
        assert_eq!(saved.status(), StatusCode::SEE_OTHER);
        post(&state, "/api/observations/1/approve", "", Some(&kim)).await;
        post(
            &state,
            "/api/observations/3/decline",
            "reason=Wrong+robot",
            Some(&kim),
        )
        .await;
        assert_eq!(review_state(&state, 3).await.0, "declined");
        // Kim is on 254 in Q3.
        assign(&state, 3, 254, Some(2), None).await;

        let body = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now",
                Some(&admin),
            )
            .await,
        )
        .await;
        let coverage = &body[body.find(r#"id="coverage-detail""#).expect("coverage")..];
        let table = &coverage[coverage.find(r#"id="team-coverage""#).expect("teams")..];
        let table = &table[..table.find("</table>").unwrap()];
        let row = |team: i32| {
            let at = table
                .find(&format!(r#"team={team}">{team}</a>"#))
                .unwrap_or_else(|| panic!("row for {team}"));
            let start = table[..at].rfind("<tr>").unwrap();
            let end = at + table[at..].find("</tr>").unwrap();
            table[start..end].to_string()
        };
        let counts = |team: i32| {
            let row = row(team);
            ["Approved", "Waiting", "Assigned", "Quals left"].map(|label| {
                let cell = format!(r#"<td data-label="{label}">"#);
                let at = row.find(&cell).expect(label) + cell.len();
                row[at..at + row[at..].find("</td>").unwrap()]
                    .parse::<usize>()
                    .unwrap()
            })
        };

        assert_eq!(counts(254), [1, 0, 1, 2], "approved, and Q3 assigned");
        assert!(row(254).contains("On track") && !row(254).contains("edit="));
        assert_eq!(counts(10101), [0, 1, 0, 2], "waiting");
        assert!(row(10101).contains("Assign 1 more"));
        assert!(row(10101).contains(
            r#"href="/lead-scout/assignments?event=2026now&#38;edit=2026now_qm3#edit">Assign Q3</a>"#
        ));
        assert_eq!(counts(1), [0, 0, 0, 2], "declined counts nowhere");
        assert!(row(1).contains("Assign 2 more") && row(1).contains(">Assign Q2</a>"));
        assert_eq!(counts(2), [0, 0, 0, 2]);
        assert!(
            table.find(">10101</a>").unwrap() < table.find(">254</a>").unwrap(),
            "teams to assign before teams on track"
        );
    }

    #[tokio::test]
    async fn coverage_and_both_grids_refresh_themselves() {
        let (state, admin) = after_q1().await;
        let body = text(
            get(
                &state,
                "/lead-scout/assignments?event=2026now&edit=2026now_qm2",
                Some(&admin),
            )
            .await,
        )
        .await;
        let regions: Vec<String> = live_regions(&body).into_iter().map(|r| r.0).collect();
        assert_eq!(
            regions,
            [
                "coverage",
                "upcoming-grid",
                "played-grid",
                "coverage-detail"
            ]
        );
        assert!(
            live_regions(&body)
                .iter()
                .all(|r| r.1 == "/lead-scout/assignments?event=2026now"),
            "from the grid itself, not the editor or a done= note"
        );
        assert_live_regions_resolve(&state, &body, &admin).await;
    }

    // ── Review (L8-L10) ─────────────────────────────────────────────────────

    /// The scout (user 1, the admin) records 254 and 10101 in Q2, the second
    /// with no notes. Returns the state, the admin's cookies, and Kim's.
    async fn two_pending() -> (AppState, String, String) {
        let (state, admin) = scouting().await;
        let kim = with_kim(&state).await;
        // Kim reviews: make Kim a lead.
        state
            .repo
            .with(|c| c.execute("UPDATE users SET is_lead_scout = 1 WHERE id = 2", []))
            .expect("promote");
        for (team, id, answers) in [
            (254, RECORD_ID, GOOD_ANSWERS),
            (
                10101,
                "0191f7ac-1234-7000-8000-0000000000bb",
                "f.robot_status=disabled&f.auto_launched=0&f.launched=1&f.fouls_observed=0",
            ),
        ] {
            let saved = post(
                &state,
                "/api/submission",
                &observation_form(team, id, answers),
                Some(&admin),
            )
            .await;
            assert_eq!(saved.status(), StatusCode::SEE_OTHER);
        }
        (state, admin, kim)
    }

    async fn review_state(state: &AppState, id: i64) -> (String, Option<String>) {
        state
            .repo
            .with(|c| {
                c.query_row(
                    "SELECT review_state, review_note FROM observations WHERE id = ?",
                    (id,),
                    |row| row.try_into(),
                )
            })
            .expect("row")
    }

    #[tokio::test]
    async fn the_queue_lists_what_is_waiting_oldest_first_with_the_notes_flag() {
        let (state, _, kim) = two_pending().await;
        let body = text(get(&state, "/lead-scout?event=2026now", Some(&kim)).await).await;

        assert!(body.contains("<strong>2</strong> waiting, oldest first."));
        let first = body.find("Q2 · 254 · Red 2").expect("254");
        let second = body.find("Q2 · 10101 · Red 1").expect("10101");
        assert!(first < second, "oldest first");
        assert!(body[first..second].contains("badge-teal\">Clean"));
        assert!(body[second..].contains("badge-amber\">Missing notes"));
        assert!(body.contains(r#"href="/lead-scout/submissions/1?event=2026now""#));
    }

    #[tokio::test]
    async fn the_review_page_reads_the_answers_off_the_form() {
        let (state, _, kim) = two_pending().await;
        let body = text(
            get(
                &state,
                "/lead-scout/submissions/1?event=2026now",
                Some(&kim),
            )
            .await,
        )
        .await;
        assert!(body.contains("<h1>Q2 · Team 254 · Red 2</h1>"), "{body}");
        assert!(body.contains("Recorded by Sam, just now."));
        let position = body.find("<dt>Robot status</dt>").expect("listed");
        assert!(
            body[position..]
                .trim_start_matches(|c: char| c != '<')
                .contains("<dd>Played</dd>")
        );
        assert!(body.contains("Approve and see the next"));

        let missing = get(&state, "/lead-scout/submissions/99", Some(&kim)).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_blank_note_on_the_review_page_is_a_dash_not_the_fields_label() {
        let (state, _, kim) = two_pending().await;
        // Observation 2 was saved with no notes; observation 1 with some.
        let blank = text(
            get(
                &state,
                "/lead-scout/submissions/2?event=2026now",
                Some(&kim),
            )
            .await,
        )
        .await;
        assert!(!blank.contains("Anything the numbers miss"), "{blank}");
        assert!(blank.contains(r#"<dd class="alone">—</dd>"#));
        let written = text(
            get(
                &state,
                "/lead-scout/submissions/1?event=2026now",
                Some(&kim),
            )
            .await,
        )
        .await;
        // Written (even if held back from another team), it keeps its label.
        assert!(written.contains("<dt>Anything the numbers miss</dt>"));
    }

    // ── Notes privacy (U13) ─────────────────────────────────────────────────

    #[tokio::test]
    async fn notes_are_read_only_by_the_team_that_wrote_them() {
        // Sam, on 10101, saved observation 1 with notes.
        let (state, sam, kim) = two_pending().await;
        let page = "/lead-scout/submissions/1?event=2026now";

        let own = text(get(&state, page, Some(&sam)).await).await;
        assert!(
            own.contains("tippy on the ramp"),
            "the writing team reads them"
        );

        // Kim is a lead with no team: sees the numbers, not the prose.
        let teamless = text(get(&state, page, Some(&kim)).await).await;
        assert!(!teamless.contains("tippy"), "{teamless}");
        assert!(teamless.contains("Only scouts on team 10101 can read these notes."));
        assert!(
            teamless.contains("<dd>Played</dd>"),
            "numbers and choices still show"
        );

        // Lee leads team 254: another team's notes are not theirs either.
        let lee = session_cookie_from(
            &post(
                &state,
                "/api/auth/signup",
                "name=Lee&email=lee%40example.com&team_number=254&password=longenough1&confirm_password=longenough1",
                None,
            )
            .await,
        )
        .expect("session");
        state
            .repo
            .with(|c| {
                c.execute(
                    "UPDATE users SET is_lead_scout = 1 WHERE email = 'lee@example.com'",
                    [],
                )
            })
            .expect("promote");
        let other = text(get(&state, page, Some(&lee)).await).await;
        assert!(other.contains("<h1>Q2 · Team 254 · Red 2</h1>"), "{other}");
        assert!(!other.contains("tippy"));
    }

    #[tokio::test]
    async fn notes_saved_without_a_team_are_read_by_nobody() {
        let (state, sam, _) = two_pending().await;
        state
            .repo
            .with(|c| {
                c.execute(
                    "UPDATE observations SET submitting_team = NULL WHERE id = 1",
                    [],
                )
            })
            .expect("teamless");
        let body = text(
            get(
                &state,
                "/lead-scout/submissions/1?event=2026now",
                Some(&sam),
            )
            .await,
        )
        .await;
        assert!(!body.contains("tippy"));
        assert!(body.contains("Saved without a team, so nobody can read these notes."));
    }

    #[tokio::test]
    async fn approving_moves_on_to_the_next_and_then_back_to_the_queue() {
        let (state, _, kim) = two_pending().await;
        let response = post(
            &state,
            "/api/observations/1/approve?event=2026now",
            "then=next",
            Some(&kim),
        )
        .await;
        assert_eq!(
            location(&response),
            "/lead-scout/submissions/2?event=2026now&reviewed=approved"
        );
        assert_eq!(review_state(&state, 1).await.0, "approved");
        let next = text(get(&state, location(&response), Some(&kim)).await).await;
        assert!(next.contains("Approved. Here is the next one."));

        let response = post(
            &state,
            "/api/observations/2/approve?event=2026now",
            "then=queue",
            Some(&kim),
        )
        .await;
        assert_eq!(
            location(&response),
            "/lead-scout?event=2026now&reviewed=approved#review"
        );
        let queue = text(get(&state, location(&response), Some(&kim)).await).await;
        assert!(queue.contains("Nothing waiting."));
    }

    #[tokio::test]
    async fn a_decline_needs_a_reason_and_the_scout_is_told_it() {
        let (state, admin, kim) = two_pending().await;

        let refused = text(
            post(
                &state,
                "/api/observations/1/decline",
                "reason=+++",
                Some(&kim),
            )
            .await,
        )
        .await;
        assert!(refused.contains("Not declined. Say why, so the scout can fix it."));
        assert_eq!(review_state(&state, 1).await.0, "pending");

        let response = post(
            &state,
            "/api/observations/1/decline",
            "reason=That+was+1678&then=queue",
            Some(&kim),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            review_state(&state, 1).await,
            ("declined".into(), Some("That was 1678".into())),
            "kept, with the reason"
        );

        let scout = text(get(&state, "/submission", Some(&admin)).await).await;
        assert!(scout.contains("Kim declined your record of team 254 in Q2: “That was 1678”"));
        assert!(scout.contains(
            r#"<a class="btn btn-secondary" href="/submission?event=2026now&#38;match=2026now_qm2&#38;team=254">Record it again</a>"#
        ));

        // Recording it again is allowed, and answers the decline.
        let again = post(
            &state,
            "/api/submission",
            &observation_form(254, "0191f7ac-1234-7000-8000-0000000000cc", GOOD_ANSWERS),
            Some(&admin),
        )
        .await;
        assert_eq!(again.status(), StatusCode::SEE_OTHER);
        let scout = text(get(&state, "/submission", Some(&admin)).await).await;
        assert!(!scout.contains("declined your record"));
    }

    #[tokio::test]
    async fn a_second_verdict_on_one_observation_is_not_recorded() {
        let (state, admin, kim) = two_pending().await;
        post(&state, "/api/observations/1/approve", "", Some(&kim)).await;
        let body = text(
            post(
                &state,
                "/api/observations/1/decline",
                "reason=late",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(body.contains("This was already reviewed, so your verdict was not recorded."));
        assert!(body.contains("Approved by Kim"));
        assert_eq!(review_state(&state, 1).await.0, "approved");
    }

    #[tokio::test]
    async fn a_lead_can_put_a_verdict_back_to_waiting() {
        let (state, admin, kim) = two_pending().await;
        post(
            &state,
            "/api/observations/1/decline",
            "reason=That+was+1678",
            Some(&kim),
        )
        .await;
        let page = text(
            get(
                &state,
                "/lead-scout/submissions/1?event=2026now",
                Some(&kim),
            )
            .await,
        )
        .await;
        assert!(page.contains(r#"action="/api/observations/1/reopen?event=2026now""#));

        let response = post(
            &state,
            "/api/observations/1/reopen?event=2026now",
            "",
            Some(&kim),
        )
        .await;
        assert_eq!(
            location(&response),
            "/lead-scout/submissions/1?event=2026now&reviewed=pending"
        );
        assert_eq!(review_state(&state, 1).await, ("pending".into(), None));
        let page = text(get(&state, location(&response), Some(&kim)).await).await;
        assert!(page.contains("Put back to waiting. Review it again below."));
        assert!(!page.contains("Here is the next one."));
        assert!(page.contains("Put back to waiting by Kim, just now."));
        assert!(page.contains("Approve and see the next"), "{page}");

        // The scout no longer sees the decline, and the queue has it again.
        let scout = text(get(&state, "/submission", Some(&admin)).await).await;
        assert!(!scout.contains("declined your record"));
        let queue = text(get(&state, "/lead-scout?event=2026now", Some(&kim)).await).await;
        assert!(queue.contains("<strong>2</strong> waiting"));

        // Already waiting: nothing to undo.
        let again = text(post(&state, "/api/observations/1/reopen", "", Some(&kim)).await).await;
        assert!(again.contains("This is already waiting for review."));
        let missing = post(&state, "/api/observations/99/reopen", "", Some(&kim)).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn only_a_lead_reviews() {
        let (state, _, _) = two_pending().await;
        let response = post(
            &state,
            "/api/auth/signup",
            "name=Lee&email=lee%40example.com&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let scout = session_cookie_from(&response).expect("session");
        for (method_post, uri) in [
            (false, "/lead-scout/submissions/1"),
            (true, "/api/observations/1/approve"),
            (true, "/api/observations/1/decline"),
            (true, "/api/observations/1/reopen"),
        ] {
            let response = if method_post {
                post(&state, uri, "reason=no", Some(&scout)).await
            } else {
                get(&state, uri, Some(&scout)).await
            };
            assert_eq!(location(&response), "/", "{uri}");
        }
        assert_eq!(review_state(&state, 1).await.0, "pending");
    }

    // ── Rankings (L11) and point values (L12) ───────────────────────────────

    /// What the season schema scores these answers at, so the tests do not
    /// hard-code 2026's point values.
    fn scored(
        state: &AppState,
        answers: &str,
        overrides: &tt_core::season::WeightOverrides,
    ) -> i64 {
        let pairs: Vec<(String, String)> = answers
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_string(), v.replace('+', " ")))
            .collect();
        let payload = tt_core::form::read_answers(
            &state.season,
            &tt_core::form::RawAnswers::from_pairs(&pairs),
        )
        .expect("valid answers");
        state.season.score(&payload, overrides)
    }

    const FEW_ANSWERS: &str =
        "f.robot_status=disabled&f.auto_launched=0&f.launched=1&f.fouls_observed=0";

    /// Team 254 in Q2: Sam's observation and Kim's, both approved; 10101: Sam's,
    /// still pending.
    async fn ranked() -> (AppState, String) {
        let (state, admin, kim) = two_pending().await;
        let kims = observation_form(254, "0191f7ac-1234-7000-8000-0000000000dd", FEW_ANSWERS);
        let saved = post(&state, "/api/submission", &kims, Some(&kim)).await;
        assert_eq!(saved.status(), StatusCode::SEE_OTHER);
        for id in [1, 3] {
            post(
                &state,
                &format!("/api/observations/{id}/approve"),
                "",
                Some(&kim),
            )
            .await;
        }
        (state, admin)
    }

    fn ranking_row(body: &str, team: i32) -> &str {
        let at = body
            .find(&format!("<th scope=\"row\">{team}</th>"))
            .unwrap_or_else(|| panic!("row for {team}"));
        let start = body[..at].rfind("<tr>").unwrap();
        let end = at + body[at..].find("</tr>").unwrap();
        &body[start..end]
    }

    #[tokio::test]
    async fn rankings_show_what_scouts_recorded_a_column_each_and_sort_by_it() {
        // DR1. 254's two approved observations are both of Q2: one match,
        // launched 9 and 1, so 5.0 a match.
        let (state, admin) = ranked().await;
        let page = |query: &str| {
            let state = state.clone();
            let admin = admin.clone();
            let url = format!("/lead-scout/rankings?event=2026now{query}");
            async move { text(get(&state, &url, Some(&admin)).await).await }
        };

        // Every count by default, each a sort link that keeps the columns.
        let body = page("").await;
        assert!(body.contains(">Teleop launches</a>"), "{body}");
        assert!(body.contains(r#"title="fewer is better""#), "fouls");
        assert!(
            !body.contains(">Parked at the end</a>"),
            "yes/no only when asked"
        );
        assert!(
            ranking_row(&body, 254).contains(r#"data-label="Teleop launches">5.0</td>"#),
            "{}",
            ranking_row(&body, 254)
        );
        assert!(ranking_row(&body, 10101).contains(r#"data-label="Teleop launches">—</td>"#));
        assert!(body.contains("sort=m.launched&#38;col=auto_launched&#38;col=launched"));
        assert!(body.contains(r#"value="teleop_park"> <span>Parked at the end (how often)"#));

        // Sorted by it: the team that did it most first, the column marked.
        let body = page("&sort=m.launched").await;
        assert!(
            body.find("<th scope=\"row\">254</th>").unwrap()
                < body.find("<th scope=\"row\">10101</th>").unwrap()
        );
        assert!(
            body.contains(r#"<td class="num metric current" data-label="Teleop launches">5.0"#)
        );
        assert!(body.contains(r#"<input type="hidden" name="sort" value="m.launched">"#));

        // Chosen columns, and none.
        let body = page("&cols=1&col=teleop_park").await;
        assert!(ranking_row(&body, 254).contains(r#"data-label="Parked at the end">100%</td>"#));
        assert!(!body.contains(">Teleop launches</a>"));
        let body = page("&cols=1").await;
        assert!(!body.contains(r#"class="num metric""#));
    }

    #[tokio::test]
    async fn rankings_average_approved_observations_and_say_how_many() {
        let (state, admin) = ranked().await;
        let none = tt_core::season::WeightOverrides::new();
        let average =
            (scored(&state, GOOD_ANSWERS, &none) + scored(&state, FEW_ANSWERS, &none)) as f64 / 2.0;

        let body = text(get(&state, "/lead-scout/rankings", Some(&admin)).await).await;
        assert!(
            body.contains(">Score (scout estimate)</a>"),
            "the score is labelled an estimate"
        );
        let row = ranking_row(&body, 254);
        assert!(
            row.contains(&format!(
                "<td class=\"num score\" data-label=\"Score (scout estimate)\">{average:.1}</td>"
            )),
            "{row}"
        );
        assert!(row.contains("2 <span class=\"badge badge-gray\">thin</span>"));

        // 10101's only observation is pending: listed, unscored, and counted
        // as waiting.
        let row = ranking_row(&body, 10101);
        assert!(
            row.contains("<td class=\"num score\" data-label=\"Score (scout estimate)\">—</td>")
        );
        assert!(body.contains("1 more is waiting for review and not counted yet."));
    }

    #[tokio::test]
    async fn rankings_say_how_old_their_numbers_are() {
        let (state, admin) = ranked().await;
        let body = text(get(&state, "/lead-scout/rankings", Some(&admin)).await).await;
        assert!(
            body.contains("; the latest was recorded just now."),
            "{body}"
        );
        assert!(body.contains(&format!(
            "Rank comes from {}, and none has been synced yet.",
            tt_core::upstream::RANK_SOURCE
        )));

        // Half an hour old, while the event is running: flagged (I12).
        let then = chrono::Utc::now() - chrono::TimeDelta::minutes(30);
        let stats = tt_core::records::TeamEventStats {
            team_number: 254,
            event_key: "2026now".into(),
            rank: Some(1),
            synced_at: Some(then),
            ..Default::default()
        };
        state
            .repo
            .upsert_team_stats(&stats, then)
            .await
            .expect("stats");
        let body = text(get(&state, "/lead-scout/rankings", Some(&admin)).await).await;
        assert!(body.contains(
            r#"last updated 30 minutes ago <span class="badge badge-amber">stale</span>."#
        ));
        let team = text(get(&state, "/teams?team=254", Some(&admin)).await).await;
        assert!(
            team.contains(r#"synced 30 minutes ago <span class="badge badge-amber">stale</span>."#)
        );
    }

    #[tokio::test]
    async fn rankings_sort_by_the_column_asked_for() {
        let (state, admin) = ranked().await;
        let body = text(
            get(
                &state,
                "/lead-scout/rankings?event=2026now&sort=number",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(
            body.find("<th scope=\"row\">254</th>") < body.find("<th scope=\"row\">10101</th>")
        );
        assert!(body.contains(
            r#"<a href="/lead-scout/rankings?event=2026now&#38;sort=number&#38;col=auto_launched"#
        ));
        assert!(body.contains(r#" class="current">Team</a>"#));

        let body = text(
            get(
                &state,
                "/lead-scout/rankings?event=2026now&sort=bogus",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(
            body.contains(r#" class="current">Rank</a>"#),
            "unknown is the default"
        );
    }

    #[tokio::test]
    async fn changed_point_values_change_the_rankings() {
        let (state, admin) = ranked().await;
        let form = text(get(&state, "/lead-scout/weights", Some(&admin)).await).await;
        assert!(form.contains(r#"name="weight_launched____each" value="0""#));

        let response = post(
            &state,
            "/api/weights?event=2026now",
            "weight_launched____each=5",
            Some(&admin),
        )
        .await;
        assert_eq!(
            location(&response),
            "/lead-scout/weights?event=2026now&saved=1"
        );
        let saved = text(get(&state, location(&response), Some(&admin)).await).await;
        assert!(saved.contains("Saved. Rankings use the new values now."));
        assert!(saved.contains("1 changed from the season"));

        let mut overrides = tt_core::season::WeightOverrides::new();
        overrides.set("launched", tt_core::season::COUNTER_UNIT, 5);
        let average = (scored(&state, GOOD_ANSWERS, &overrides)
            + scored(&state, FEW_ANSWERS, &overrides)) as f64
            / 2.0;
        let body = text(get(&state, "/lead-scout/rankings", Some(&admin)).await).await;
        assert!(ranking_row(&body, 254).contains(&format!("{average:.1}")));

        let response = post(&state, "/api/weights/reset", "", Some(&admin)).await;
        assert_eq!(location(&response), "/lead-scout/weights?saved=reset");
        assert!(state.repo.weight_overrides().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn one_bad_point_value_saves_nothing() {
        let (state, admin) = ranked().await;
        let response = post(
            &state,
            "/api/weights",
            "weight_launched____each=5&weight_auto_launched____each=500",
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = text(response).await;
        assert!(body.contains("Nothing was saved."));
        assert!(
            body.contains(r#"name="weight_auto_launched____each" value="500""#),
            "as typed"
        );
        assert!(body.contains("A whole number from -100 to 100."));
        assert!(state.repo.weight_overrides().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_a_lead_sees_rankings_or_changes_point_values() {
        let (state, _, _) = two_pending().await;
        let response = post(
            &state,
            "/api/auth/signup",
            "name=Lee&email=lee%40example.com&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let scout = session_cookie_from(&response).expect("session");
        for uri in ["/lead-scout/rankings", "/lead-scout/weights"] {
            assert_eq!(
                location(&get(&state, uri, Some(&scout)).await),
                "/",
                "{uri}"
            );
        }
        for uri in ["/api/weights", "/api/weights/reset"] {
            let response = post(&state, uri, "weight_launched____each=9", Some(&scout)).await;
            assert_eq!(location(&response), "/", "{uri}");
        }
        assert!(state.repo.weight_overrides().await.unwrap().is_empty());
    }

    // ── Team profile (U11, U12) ─────────────────────────────────────────────

    #[tokio::test]
    async fn a_team_page_brings_stats_scouting_and_matches_together() {
        let (state, admin) = ranked().await;
        let stats = tt_core::records::TeamEventStats {
            team_number: 254,
            event_key: "2026now".into(),
            rank: Some(4),
            opr: Some(41.256),
            wins: Some(3),
            losses: Some(1),
            synced_at: Some(chrono::Utc::now()),
            ..Default::default()
        };
        state
            .repo
            .upsert_team_stats(&stats, chrono::Utc::now())
            .await
            .expect("stats");

        let body = text(get(&state, "/teams?team=254", Some(&admin)).await).await;
        assert!(body.contains("<h1>254 · Team 254</h1>"), "{body}");
        assert!(body.contains("<dt>OPR</dt><dd>41.26</dd>"));
        assert!(body.contains("<dt>Record</dt><dd>3W 1L</dd>"));
        assert!(
            !body.contains("<dt>DPR</dt>"),
            "not synced is left out, never a zero"
        );
        assert!(body.contains("synced just now"));

        // U12: both approved observations, one rule: a tally, most common
        // first, a tie in form order.
        assert!(body.contains("From 2 approved observations, the latest recorded just now."));
        assert!(body.contains("<dt>Robot status</dt><dd>Played 1 · Disabled 1</dd>"));
        assert!(body.contains("<dt>Teleop launches</dt><dd>avg 5.0 · best 9</dd>"));
        assert!(
            body.contains(r#"<p class="text-answer">tippy on the ramp</p>"#),
            "Sam's own team's notes"
        );

        assert!(body.contains("<strong>Q1</strong>") && body.contains("<strong>Q2</strong>"));
        assert!(body.contains(
            r#"<a href="/submission?event=2026now&#38;match=2026now_qm2&#38;team=254">Scout</a>"#
        ));
    }

    #[tokio::test]
    async fn a_team_page_shows_only_the_viewers_own_teams_notes() {
        // Sam (10101) wrote notes on 254 in Q2; Kim (no team) wrote none.
        let (state, sam) = ranked().await;
        let own = text(get(&state, "/teams?team=254", Some(&sam)).await).await;
        assert!(own.contains("Only notes by scouts on team 10101 are shown."));
        assert!(
            own.contains("<p class=\"muted\">Q2 · Sam · Anything the numbers miss</p>"),
            "{own}"
        );
        assert!(own.contains("tippy on the ramp"));

        // Lee, on 254, reads about their own robot, but not 10101's notes.
        let lee = session_cookie_from(
            &post(
                &state,
                "/api/auth/signup",
                "name=Lee&email=lee%40example.com&team_number=254&password=longenough1&confirm_password=longenough1",
                None,
            )
            .await,
        )
        .expect("session");
        let other = text(get(&state, "/teams?team=254", Some(&lee)).await).await;
        assert!(
            other.contains("From 2 approved observations,"),
            "the numbers are shared"
        );
        assert!(other.contains("No notes from team 254 in these observations yet."));
        assert!(!other.contains("tippy"));

        let ada = session_cookie_from(
            &post(
                &state,
                "/api/auth/signup",
                "name=Ada&email=ada%40example.com&password=longenough1&confirm_password=longenough1",
                None,
            )
            .await,
        )
        .expect("session");
        let teamless = text(get(&state, "/teams?team=254", Some(&ada)).await).await;
        assert!(teamless.contains("Your account has no team, so none are shown."));
        assert!(!teamless.contains("tippy"));
    }

    // ── Notes view (U22) ────────────────────────────────────────────────────

    /// `ranked`, with a second note from Sam: on 10101, in observation 2, at
    /// first still pending. Sam's note on 254 is set an hour earlier.
    async fn two_notes() -> (AppState, String) {
        let (state, sam) = ranked().await;
        let hour_ago = (chrono::Utc::now() - chrono::TimeDelta::hours(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        state
            .repo
            .with(|c| {
                c.execute(
                    "UPDATE observations SET observed_at = ? WHERE id = 1",
                    (hour_ago,),
                )
            })
            .expect("an hour ago");
        state.repo.with(|c| c.execute("UPDATE observations SET payload = json_set(payload, '$.notes', 'Plays DEFENSE well') \
             WHERE id = 2", []))
        .expect("a second note");
        (state, sam)
    }

    #[tokio::test]
    async fn the_notes_view_lists_a_teams_own_notes_newest_first_with_times() {
        let (state, sam) = two_notes().await;
        let page = "/notes?event=2026now";

        let body = text(get(&state, page, Some(&sam)).await).await;
        assert!(
            body.contains(r#"<a href="/notes?event=2026now">Notes</a>"#),
            "in the nav"
        );
        assert!(body.contains("1 note."), "{body}");
        assert!(body.contains("1 more with notes is waiting for review."));
        assert!(body.contains("tippy on the ramp"));
        assert!(!body.contains("DEFENSE"), "not until it is approved");
        assert!(body.contains("<span>Q2 · Sam · Anything the numbers miss</span>"));
        assert!(body.contains(" · 1 hour ago</span>"), "timestamped");
        assert!(
            body.contains(r#"href="/notes?event=2026now&#38;team=254""#),
            "tap to narrow"
        );
        assert!(body.contains(r#"href="/teams?event=2026now&#38;team=254">Profile</a>"#));

        let kim = session_cookie_from(
            &post(
                &state,
                "/api/auth/login",
                "email=kim%40example.com&password=longenough1",
                None,
            )
            .await,
        )
        .expect("kim");
        post(&state, "/api/observations/2/approve", "", Some(&kim)).await;
        let body = text(get(&state, page, Some(&sam)).await).await;
        assert!(body.contains("2 notes."));
        assert!(!body.contains("waiting for review"));
        let newest = body.find("Plays DEFENSE well").expect("listed");
        let older = body.find("tippy on the ramp").expect("listed");
        assert!(newest < older, "newest first");

        let by_match =
            text(get(&state, "/notes?event=2026now&order=schedule", Some(&sam)).await).await;
        let first = by_match.find("tippy on the ramp").expect("listed");
        let second = by_match.find("Plays DEFENSE well").expect("listed");
        assert!(first < second, "same match, team order");
        assert!(by_match.contains(r#"<option value="schedule" selected>"#));
    }

    #[tokio::test]
    async fn the_notes_view_narrows_by_team_scout_and_words() {
        let (state, sam) = two_notes().await;
        let kim = session_cookie_from(
            &post(
                &state,
                "/api/auth/login",
                "email=kim%40example.com&password=longenough1",
                None,
            )
            .await,
        )
        .expect("kim");
        post(&state, "/api/observations/2/approve", "", Some(&kim)).await;
        let view = |query: &'static str| {
            let state = state.clone();
            let sam = sam.clone();
            async move {
                text(get(&state, &format!("/notes?event=2026now&{query}"), Some(&sam)).await).await
            }
        };

        let team = view("team=254").await;
        assert!(team.contains("tippy on the ramp") && !team.contains("DEFENSE"));
        assert!(team.contains("1 of 2 notes match."), "{team}");
        assert!(team.contains(r#"<option value="254" selected>254 · Team 254</option>"#));
        assert!(team.contains(r#"<a href="/notes?event=2026now&#38;order=newest">Show all</a>"#));

        let words = view("q=defense+PLAYS").await;
        assert!(words.contains("Plays DEFENSE well") && !words.contains("tippy"));
        assert!(
            words.contains(r#"value="defense PLAYS""#),
            "the search stays typed"
        );

        assert!(
            view("q=ramp&team=10101")
                .await
                .contains("0 of 2 notes match.")
        );
        let sam_id: i64 = state
            .repo
            .with(|c| {
                c.query_row("SELECT id FROM users WHERE name = 'Sam'", [], |row| {
                    row.get(0)
                })
            })
            .expect("sam");
        let scout = text(
            get(
                &state,
                &format!("/notes?event=2026now&scout={sam_id}"),
                Some(&sam),
            )
            .await,
        )
        .await;
        assert!(scout.contains("2 of 2 notes match."));
        assert!(scout.contains(&format!(
            r#"<option value="{sam_id}" selected>Sam</option>"#
        )));
        assert!(view("scout=999").await.contains("0 of 2 notes match."));
    }

    #[tokio::test]
    async fn the_notes_view_shows_no_one_another_teams_notes() {
        let (state, _) = two_notes().await;
        let lee = session_cookie_from(
            &post(
                &state,
                "/api/auth/signup",
                "name=Lee&email=lee%40example.com&team_number=254&password=longenough1&confirm_password=longenough1",
                None,
            )
            .await,
        )
        .expect("session");
        let other = text(get(&state, "/notes?event=2026now&team=254", Some(&lee)).await).await;
        assert!(
            other.contains("No notes from team 254 here yet."),
            "{other}"
        );
        assert!(!other.contains("tippy") && !other.contains("DEFENSE"));
        assert!(!other.contains("waiting for review"), "nor a count of them");

        let ada = session_cookie_from(
            &post(
                &state,
                "/api/auth/signup",
                "name=Ada&email=ada%40example.com&password=longenough1&confirm_password=longenough1",
                None,
            )
            .await,
        )
        .expect("session");
        let teamless = text(get(&state, "/notes?event=2026now", Some(&ada)).await).await;
        assert!(teamless.contains("Your account has no team, so none are shown."));
        assert!(!teamless.contains("tippy"));

        let signed_out = get(&state, "/notes", None).await;
        assert_eq!(signed_out.status(), StatusCode::SEE_OTHER);
    }

    // ── Graph view (U21) ────────────────────────────────────────────────────

    /// `ranked`, with Kim's observation of 254 moved to Q1: 254 has a point in
    /// each match, 9 pieces in teleop in Q2 and 1 in Q1.
    async fn graphed() -> (AppState, String) {
        let (state, sam) = ranked().await;
        state
            .repo
            .with(|c| {
                c.execute(
                    "UPDATE observations SET match_key = '2026now_qm1' WHERE id = 3",
                    [],
                )
            })
            .expect("into Q1");
        (state, sam)
    }

    /// The `data-graph` JSON, unescaped.
    fn graph_data(body: &str) -> serde_json::Value {
        let start = body.find("data-graph=\"").expect("data-graph") + "data-graph=\"".len();
        let end = start + body[start..].find('"').expect("closed");
        serde_json::from_str(
            &body[start..end]
                .replace("&#34;", "\"")
                .replace("&#38;", "&"),
        )
        .expect("json")
    }

    #[tokio::test]
    async fn the_graph_starts_with_the_best_scouted_teams_points_and_says_its_sources() {
        let (state, sam) = graphed().await;
        let body = text(get(&state, "/graph?event=2026now", Some(&sam)).await).await;
        assert!(
            body.contains(r#"<a href="/graph?event=2026now">Graph</a>"#),
            "in the nav"
        );
        assert!(body.contains("Showing the team with the most scouting points here."));
        assert!(
            body.contains(r#"<label class="chip" data-slot="1" title="254 · Team 254">"#),
            "{body}"
        );
        assert!(body.contains(r#"name="team" value="254" checked>"#));
        assert!(body.contains(r#"name="metric" value="points" checked>"#));
        assert!(
            body.contains(r#"name="metric" value="f.launched">"#),
            "offered, not on"
        );
        assert!(
            !body.contains(r#"value="f.robot_status""#) && !body.contains(r#"value="f.notes""#),
            "no points, no numbers"
        );
        assert!(
            !body.contains(r#"value="opr""#),
            "nothing synced from TBA, so no TBA chip"
        );
        assert!(body.contains(&format!(
            "Scouting: 2 approved observations at this event. 1 more is waiting for review. \
             No OPR, DPR, or CCWM {} yet.",
            tt_core::upstream::OPR_SOURCE
        )));
        assert!(body.contains(r#"<script src="/static/js/graph.js" defer></script>"#));
        assert!(
            body.contains(
                r#"<script src="/static/vendor/uplot/uPlot.iife.min.js" defer></script>"#
            )
        );

        // The table, for reading without the chart: Q1 then Q2.
        let none = tt_core::season::WeightOverrides::new();
        let q1 = scored(&state, FEW_ANSWERS, &none);
        let q2 = scored(&state, GOOD_ANSWERS, &none);
        assert!(body.contains(&format!(
            r#"<tr><th scope="row">Q1</th><td class="num">{q1}</td></tr>"#
        )));
        assert!(body.contains(&format!(
            r#"<tr><th scope="row">Q2</th><td class="num">{q2}</td></tr>"#
        )));

        // The script's data holds every metric for 254, in match order.
        let data = graph_data(&body);
        let teams = data["teams"].as_array().unwrap();
        assert_eq!(teams.len(), 1, "10101's only observation is pending");
        assert_eq!(teams[0]["number"], 254);
        let keys: Vec<&str> = data["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["key"].as_str().unwrap())
            .collect();
        let teleop = keys.iter().position(|k| *k == "f.launched").unwrap();
        let points = teams[0]["points"].as_array().unwrap();
        assert_eq!(points[0]["match"], "Q1");
        assert_eq!(points[0]["v"][teleop], 1.0);
        assert_eq!(points[1]["match"], "Q2");
        assert_eq!(points[1]["v"][teleop], 9.0);
        assert_eq!(points[1]["n"], 1);

        let signed_out = get(&state, "/graph", None).await;
        assert_eq!(signed_out.status(), StatusCode::SEE_OTHER);
    }

    // ── Compare (DR1) ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn compare_starts_with_the_best_scouted_and_shows_each_spread() {
        let (state, sam) = graphed().await;
        let body = text(get(&state, "/compare?event=2026now", Some(&sam)).await).await;
        assert!(
            body.contains("Showing the team with the best scout estimate here."),
            "{body}"
        );
        assert!(body.contains(r#"<a href="/teams?event=2026now&#38;team=254">254</a>"#));
        assert!(
            body.contains(r#"2 matches <span class="badge badge-gray">thin</span>"#),
            "two matches is too few to trust"
        );
        assert!(
            body.contains("median 5 · 1–9 · ±5.7 · 2 matches"),
            "teleop launches of 1 and 9, Q1 and Q2"
        );
        assert!(body.contains(r#"<svg class="cmp-box""#) || body.contains("cmp-detail"));
        assert!(body.contains(r#"<script src="/static/js/compare.js" defer></script>"#));
        assert!(body.contains(
            "Scouting: 2 approved observations at this event. 1 more is waiting for review."
        ));

        let signed_out = get(&state, "/compare", None).await;
        assert_eq!(signed_out.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn compare_is_linked_from_rankings_the_team_page_and_graph() {
        let (state, sam) = graphed().await;
        let rankings =
            text(get(&state, "/lead-scout/rankings?event=2026now", Some(&sam)).await).await;
        assert!(rankings.contains(r#"<form method="get" action="/compare" id="rank-compare">"#));
        assert!(
            rankings
                .contains(r#"<input type="checkbox" name="team" value="254" form="rank-compare""#)
        );
        let team = text(get(&state, "/teams?event=2026now&team=254", Some(&sam)).await).await;
        assert!(
            team.contains(
                r#"href="/compare?event=2026now&#38;ref=254">Compare with the best here</a>"#
            ),
            "{team}"
        );
        let graph = text(get(&state, "/graph?event=2026now", Some(&sam)).await).await;
        assert!(graph.contains(r#"href="/compare?event=2026now">Compare</a>"#));

        // Sam is on 10101: with 10101 chosen, the others are measured
        // against it unless the URL picks Nobody.
        let ours = text(
            get(
                &state,
                "/compare?event=2026now&chosen=1&team=254&team=10101",
                Some(&sam),
            )
            .await,
        )
        .await;
        assert!(
            ours.contains(r#"<option value="10101" selected>10101</option>"#),
            "{ours}"
        );
        let nobody = text(
            get(
                &state,
                "/compare?event=2026now&chosen=1&team=254&team=10101&ref=",
                Some(&sam),
            )
            .await,
        )
        .await;
        assert!(nobody.contains(r#"<option value="" selected>Nobody</option>"#));

        // The × on a column is the same comparison without that team.
        assert!(
            ours.contains(
                r#"href="/compare?event=2026now&#38;chosen=1&#38;team=10101" title="Take 254 out""#
            ),
            "{ours}"
        );
        let added = text(
            get(
                &state,
                "/compare?event=2026now&chosen=1&team=254&add=10101",
                Some(&sam),
            )
            .await,
        )
        .await;
        assert!(
            added.contains(r#"<option value="10101" selected>10101</option>"#),
            "added, and ours"
        );
        let unknown = text(
            get(
                &state,
                "/compare?event=2026now&chosen=1&team=254&add=4242",
                Some(&sam),
            )
            .await,
        )
        .await;
        assert!(unknown.contains("4242 is not a team at"), "{unknown}");

        let against = text(get(&state, "/compare?event=2026now&ref=254", Some(&sam)).await).await;
        assert!(against.contains(r#"<span class="badge badge-teal">reference</span>"#));
    }

    #[tokio::test]
    async fn the_graph_draws_what_the_url_chose_up_to_its_limits() {
        let (state, sam) = graphed().await;
        let stats = tt_core::records::TeamEventStats {
            team_number: 254,
            event_key: "2026now".into(),
            opr: Some(41.256),
            synced_at: Some(chrono::Utc::now()),
            ..Default::default()
        };
        state
            .repo
            .upsert_team_stats(&stats, chrono::Utc::now())
            .await
            .expect("stats");

        // An unknown team is ignored; OPR is per event, so flat.
        let page = "/graph?event=2026now&chosen=1&team=9999&team=254\
                    &metric=f.launched&metric=opr";
        let body = text(get(&state, page, Some(&sam)).await).await;
        assert!(!body.contains("Showing the team"), "the URL chose");
        let opr = format!("OPR ({}, per event)", tt_core::upstream::OPR_SHORT);
        assert!(body.contains(&format!(
            r#"<label class="chip" data-slot="2" title="{opr}">"#
        )));
        assert!(body.contains(&format!(
            r#"<th scope="col" class="num">Teleop launches</th><th scope="col" class="num">{opr}</th>"#
        )));
        assert!(body.contains(
            r#"<tr><th scope="row">Q1</th><td class="num">1</td><td class="num">41.26</td></tr>"#
        ));
        assert!(body.contains(
            r#"<tr><th scope="row">Q2</th><td class="num">9</td><td class="num">41.26</td></tr>"#
        ));
        assert!(body.contains(&format!(
            "OPR, DPR, and CCWM: {}, just now.",
            tt_core::upstream::OPR_SOURCE
        )));

        let four = "/graph?event=2026now&chosen=1&team=254&metric=points\
                    &metric=f.auto_launched&metric=f.launched&metric=f.fouls_observed";
        let body = text(get(&state, four, Some(&sam)).await).await;
        assert!(body.contains("Only 3 metrics fit on one chart, so 1 more was left off."));
        assert!(!body.contains(r#"name="metric" value="f.fouls_observed" checked>"#));

        // Everything tapped off: an empty chart that says what to tap, not
        // the defaults back again.
        let body = text(
            get(
                &state,
                "/graph?event=2026now&chosen=1&metric=points",
                Some(&sam),
            )
            .await,
        )
        .await;
        assert!(body.contains(">Tap a team to draw it.</p>"), "{body}");
        assert!(body.contains(r#"<label class="chip" data-slot="0" title="254 · Team 254">"#));
        assert!(body.contains(r#"<details class="graph-tables" hidden>"#));
    }

    #[tokio::test]
    async fn the_graph_runs_a_team_on_across_the_seasons_events() {
        use tt_core::matches::CompLevel;
        use tt_core::records::MatchRecord;
        let (state, sam) = graphed().await;
        seed_event(&state, "2026early", "Earlier", (-30, -28), &[254]).await;
        let record = MatchRecord {
            key: "2026early_qm7".into(),
            event_key: "2026early".into(),
            comp_level: CompLevel::Qualification,
            set_number: 1,
            match_number: 7,
            red: [Some(254), None],
            blue: [None, None],
            red_score: None,
            blue_score: None,
            winner: None,
            played: true,
            scheduled_at: None,
            actual_at: None,
        };
        state
            .repo
            .upsert_match(&record, chrono::Utc::now())
            .await
            .expect("match");
        state.repo.with(|c| c.execute("INSERT INTO observations (client_record_id, match_key, team_number, event_key, \
             alliance, payload, schema_version, review_state, observed_at, created_at, updated_at) \
             VALUES ('early-1', '2026early_qm7', 254, '2026early', 'red', \
             '{\"launched\":20}', 1, 'approved', 'x', 'x', 'x')", []))
        .expect("an earlier observation");

        let page = "/graph?event=2026now&chosen=1&team=254&metric=f.launched";
        let one = text(get(&state, page, Some(&sam)).await).await;
        assert!(!one.contains("20</td>"), "this event only");

        let body = text(get(&state, &format!("{page}&span=season"), Some(&sam)).await).await;
        assert!(body.contains(r#"name="span" value="season" checked>"#));
        let early = body
            .find(r#"<tr><th scope="row">EARLY Q7</th><td class="num">20</td></tr>"#)
            .expect("the earlier event, first");
        let now = body
            .find(r#"<tr><th scope="row">NOW Q1</th><td class="num">1</td></tr>"#)
            .expect("then this one");
        assert!(early < now);
        assert!(body.contains("Scouting: 3 approved observations at 2 events."));
    }

    #[tokio::test]
    async fn a_team_pages_notes_link_to_the_notes_view() {
        let (state, sam) = ranked().await;
        let body = text(get(&state, "/teams?team=254", Some(&sam)).await).await;
        assert!(body.contains(
            r#"<a href="/notes?event=2026now&#38;team=254">With times, and searchable, on Notes</a>"#
        ));
    }

    #[tokio::test]
    async fn a_team_page_says_what_it_cannot_show_without_going_online() {
        let (state, admin) = ranked().await;

        let empty = text(get(&state, "/teams", Some(&admin)).await).await;
        assert!(empty.contains("<h1>Teams</h1>"));
        assert!(
            empty.contains(r#"<option value="254">Team 254</option>"#),
            "type-ahead"
        );

        let typo = text(get(&state, "/teams?team=12a", Some(&admin)).await).await;
        assert!(typo.contains("“12a” is not a team number."));

        let unknown = text(get(&state, "/teams?team=9999", Some(&admin)).await).await;
        assert!(unknown.contains("There is no team 9999 on this server yet."));

        // A known team that is not at this event: pointed at where it is.
        seed_event(&state, "2026else", "Elsewhere", (20, 22), &[7777]).await;
        let away = text(get(&state, "/teams?event=2026now&team=7777", Some(&admin)).await).await;
        assert!(away.contains("Team 7777 is not at This Weekend. Its other events are below."));
        assert!(away.contains(r#"href="/teams?event=2026else&#38;team=7777""#));
    }

    #[tokio::test]
    async fn only_signed_in_people_see_team_pages_and_the_nav_links_them() {
        let (state, admin) = ranked().await;
        let anonymous = get(&state, "/teams?team=254", None).await;
        assert_eq!(location(&anonymous), "/sign-in");

        let home = text(get(&state, "/", Some(&admin)).await).await;
        assert!(home.contains(r#"<a href="/teams?event=2026now">Teams</a>"#));
    }

    // ── Drive coach (U18) ───────────────────────────────────────────────────

    #[tokio::test]
    async fn the_coach_sees_their_matches_from_the_local_schedule() {
        // Q1 played, Q2 not; team 10101 is red 1 in both. No upstream at all.
        let (state, admin) = scouting().await;
        let stats = tt_core::records::TeamEventStats {
            team_number: 254,
            event_key: "2026now".into(),
            opr: Some(45.5),
            dpr: Some(12.0),
            ..Default::default()
        };
        state
            .repo
            .upsert_team_stats(&stats, chrono::Utc::now())
            .await
            .expect("stats");

        let body = text(get(&state, "/drive-coach", Some(&admin)).await).await;
        assert!(body.contains("<h1>Drive Coach · 10101</h1>"), "{body}");
        let next = body
            .find("<h2 class=\"subhead\">Next</h2>")
            .expect("a next match");
        let played = body.find("Played, latest first").expect("a played match");
        assert!(body[next..played].contains("<strong>Q2</strong>"));
        assert!(body[next..played].contains("time not published"));
        assert!(body[played..].contains("<strong>Q1</strong>"));
        assert!(
            body.contains("OPR 45.5 · DPR 12.0"),
            "254's synced strength"
        );
        assert!(body.contains(r#"href="/teams?event=2026now&#38;team=254""#));
        assert!(body.contains(&format!(
            "OPR and DPR as {} just now.",
            tt_core::upstream::OPR_SOURCE
        )));
        assert_live_regions_resolve(&state, &body, &admin).await;

        // Half an hour old, mid-event: flagged (U14, I12).
        let then = chrono::Utc::now() - chrono::TimeDelta::minutes(30);
        state
            .repo
            .upsert_team_stats(&stats, then)
            .await
            .expect("stats");
        let body = text(get(&state, "/drive-coach", Some(&admin)).await).await;
        assert!(body.contains(&format!(
            r#"{} 30 minutes ago <span class="badge badge-amber">stale</span>."#,
            tt_core::upstream::OPR_SOURCE
        )));
    }

    #[tokio::test]
    async fn the_coach_page_says_why_it_has_nothing_to_show() {
        let (state, admin) = scouting().await;
        // A coach with no team number.
        let response = post(
            &state,
            "/api/auth/signup",
            "name=Lee&email=lee%40example.com&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let coach = session_cookie_from(&response).expect("session");
        state
            .repo
            .with(|c| {
                c.execute(
                    "UPDATE users SET is_coach = 1 WHERE email = 'lee@example.com'",
                    [],
                )
            })
            .expect("promote");
        let body = text(get(&state, "/drive-coach", Some(&coach)).await).await;
        assert!(body.contains("Your account has no team number"));

        // A team that is not on this event's schedule.
        state
            .repo
            .with(|c| c.execute("UPDATE users SET team_number = 9999 WHERE id = 1", []))
            .expect("move team");
        let body = text(get(&state, "/drive-coach?event=2026now", Some(&admin)).await).await;
        assert!(body.contains("Team 9999 is not on the schedule at This Weekend."));
    }

    // ── Assignment-driven scouting (L3-L5) ─────────────────────────────────

    #[tokio::test]
    async fn an_assigned_scout_lands_on_their_robot_with_no_list_to_pick_from() {
        let (state, cookies) = scouting().await;
        assign(&state, 2, 254, Some(1), None).await;

        let body = text(get(&state, "/submission", Some(&cookies)).await).await;
        assert!(body.contains("You are scouting"), "{body}");
        assert!(
            body.contains(r#"<p class="assigned-team"><strong>254</strong> <span>Team 254</span>"#)
        );
        assert!(body.contains("Q2 · Red 2"));
        assert!(body.contains(r#"<input type="hidden" name="team" value="254">"#));
        assert!(
            !body.contains(r#"id="match-picker""#),
            "no picker to mis-tap"
        );
        assert!(
            body.contains(r#"href="/submission?event=2026now&#38;match=2026now_qm2&#38;choose=1""#)
        );
    }

    #[tokio::test]
    async fn an_assignment_to_the_tablet_holds_for_whoever_signs_in_on_it() {
        let (state, cookies) = scouting().await;
        assign(&state, 2, 10101, None, Some(1)).await;

        let on_tablet = text(get(&state, "/submission", Some(&cookies)).await).await;
        assert!(on_tablet.contains(r#"name="team" value="10101""#));

        // The same scout in another browser is not on that tablet.
        let session = cookies.split("; ").next().unwrap();
        let elsewhere = text(get(&state, "/submission", Some(session)).await).await;
        assert!(elsewhere.contains(r#"id="match-picker""#));
        assert!(!elsewhere.contains("You are scouting"));
    }

    #[tokio::test]
    async fn choosing_another_robot_is_deliberate_and_said_out_loud() {
        let (state, cookies) = scouting().await;
        assign(&state, 2, 254, Some(1), None).await;

        let picker = text(
            get(
                &state,
                "/submission?match=2026now_qm2&choose=1",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(picker.contains(r#"id="match-picker""#));
        assert!(picker.contains(r#"<span class="robot-yours">Yours</span>"#));

        let other = text(
            get(
                &state,
                "/submission?match=2026now_qm2&team=10101",
                Some(&cookies),
            )
            .await,
        )
        .await;
        assert!(other.contains(
            "You are assigned team 254 in Q2. Make sure 10101 is the robot you are watching."
        ));
        assert!(
            other.contains(r#"name="team" value="10101""#),
            "but it is allowed"
        );
    }

    #[tokio::test]
    async fn after_a_save_the_next_assignment_is_one_tap_away() {
        let (state, cookies) = scouting().await;
        seed_match(&state, 3, false).await;
        assign(&state, 2, 254, Some(1), None).await;
        assign(&state, 3, 10101, Some(1), None).await;

        let response = post(
            &state,
            "/api/submission",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&cookies),
        )
        .await;
        let body = text(get(&state, location(&response), Some(&cookies)).await).await;
        assert!(body.contains("Saved team 254 in Q2."));
        assert!(
            body.contains(
                r#"<a class="btn btn-primary" href="/submission?event=2026now&#38;match=2026now_qm3&#38;team=10101">Scout team 10101 in Q3</a>"#
            ),
            "{body}"
        );

        // And with no match named, the page is now on Q3.
        let body = text(get(&state, "/submission", Some(&cookies)).await).await;
        assert!(body.contains("Q3 · Red 1"));
    }

    #[tokio::test]
    async fn a_recorded_assignment_stops_steering_the_page() {
        let (state, cookies) = scouting().await;
        assign(&state, 2, 254, Some(1), None).await;
        post(
            &state,
            "/api/submission",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&cookies),
        )
        .await;

        let body = text(get(&state, "/submission", Some(&cookies)).await).await;
        assert!(!body.contains("You are scouting"));
        assert!(body.contains(r#"id="match-picker""#));
    }

    #[tokio::test]
    async fn an_assigned_robot_in_a_played_match_is_still_to_record() {
        let (state, cookies) = scouting().await;
        assign(&state, 1, 254, Some(1), None).await;

        let body = text(get(&state, "/submission", Some(&cookies)).await).await;
        assert!(body.contains("Still to record"));
        assert!(body.contains(
            r#"<a href="/submission?event=2026now&#38;match=2026now_qm1&#38;team=254">team 254 in Q1</a>"#
        ));
    }

    #[tokio::test]
    async fn a_typed_team_number_opens_its_next_match() {
        let (state, cookies) = scouting().await;
        let picker = text(get(&state, "/submission", Some(&cookies)).await).await;
        assert!(
            picker.contains(r#"<option value="254">Team 254</option>"#),
            "type-ahead"
        );

        let body = text(get(&state, "/submission?team=254", Some(&cookies)).await).await;
        assert!(
            body.contains("Q2 · Team 254 · Red 2"),
            "Q1 is played; Q2 is next"
        );

        let body = text(get(&state, "/submission?team=9999", Some(&cookies)).await).await;
        assert!(body.contains("Team 9999 is not on the schedule at This Weekend."));
    }

    // ── No Unpoly: plain pages and live regions (U8) ────────────────────────

    #[tokio::test]
    async fn every_script_and_stylesheet_a_page_loads_is_served() {
        let (state, cookie) = scouting().await;
        let body = text(
            get(
                &state,
                "/submission?match=2026now_qm2&team=254",
                Some(&cookie),
            )
            .await,
        )
        .await;

        let assets: Vec<&str> = body
            .split(['"', '\''])
            .filter(|s| s.starts_with("/static/"))
            .collect();
        assert!(assets.len() >= 5, "{assets:?}");
        for asset in assets {
            let response = get(&state, asset, None).await;
            assert_eq!(response.status(), StatusCode::OK, "{asset}");
        }
    }

    /// Every live region on `body`, as the `(id, url)` static/js/live.js reads
    /// off its tag.
    fn live_regions(body: &str) -> Vec<(String, String)> {
        body.match_indices(" data-live=\"")
            .map(|(at, _)| {
                let start = body[..at].rfind('<').expect("inside a tag");
                let end = at + body[at..].find('>').expect("the tag ends");
                let tag = &body[start..end];
                let attr = |name: &str| {
                    let from = tag.find(&format!(" {name}=\""))? + name.len() + 3;
                    let len = tag[from..].find('"')?;
                    Some(tag[from..from + len].replace("&#38;", "&"))
                };
                (
                    attr("id").expect("a live region needs an id"),
                    attr("data-live").expect("and a page to refresh from"),
                )
            })
            .collect()
    }

    /// What live.js relies on: each region's URL answers with a page holding
    /// exactly one element with the region's id. Returns those pages.
    async fn assert_live_regions_resolve(
        state: &AppState,
        body: &str,
        cookie: &str,
    ) -> Vec<String> {
        let regions = live_regions(body);
        assert!(!regions.is_empty(), "no live region on the page");
        let mut pages = Vec::new();
        for (id, url) in regions {
            let response = get(state, &url, Some(cookie)).await;
            assert_eq!(response.status(), StatusCode::OK, "{url}");
            let page = text(response).await;
            let found = page.matches(&format!(" id=\"{id}\"")).count();
            assert_eq!(found, 1, "#{id} on {url}");
            pages.push(page);
        }
        pages
    }

    #[tokio::test]
    async fn the_sync_card_refreshes_itself_from_the_lead_scout_page() {
        let (state, admin) = scouting().await;
        let body = text(get(&state, "/lead-scout?event=2026now", Some(&admin)).await).await;

        let page = "/lead-scout?event=2026now".to_string();
        assert_eq!(
            live_regions(&body),
            [
                ("review-queue".to_string(), page.clone()),
                ("upstream-status".to_string(), page),
            ]
        );
        assert_live_regions_resolve(&state, &body, &admin).await;

        // Once the session is gone the refresh lands on sign-in, which has no
        // such element, so live.js keeps the card instead of swapping in a form.
        let signed_out = get(&state, "/lead-scout?event=2026now", None).await;
        assert_eq!(signed_out.headers()[header::LOCATION], "/sign-in");
        let sign_in = text(get(&state, "/sign-in", None).await).await;
        assert!(!sign_in.contains(r#"id="upstream-status""#));
    }

    #[tokio::test]
    async fn after_a_sync_press_the_card_refreshes_from_the_page_not_the_post() {
        let state = with_first_stub(migrated_state().await).await;
        let admin = signed_up(&state).await;

        // The address bar now says /api/frc/sync; the region must not.
        let body = text(sync_request(&state, BROWSER_ACCEPT, Some(&admin)).await).await;
        let refreshed = assert_live_regions_resolve(&state, &body, &admin).await;

        // The outcome of the press sits outside the region, so a refresh
        // cannot take it away while the lead scout is reading it.
        let outcome = body.find("Synced 1 event(s)").expect("outcome shown");
        let region = body.find(r#"id="upstream-status""#).expect("region");
        assert!(outcome < region);
        assert!(!refreshed[0].contains("Synced 1 event(s)"));
    }

    #[tokio::test]
    async fn the_sync_card_counts_what_is_stored_for_the_event() {
        let (state, admin) = scouting().await; // two teams; Q1 played, Q2 not
        let page = || get(&state, "/lead-scout?event=2026now", Some(&admin));

        let body = text(page().await).await;
        assert!(
            body.contains("This Weekend: 2 teams · 2 matches, 1 played"),
            "{body}"
        );

        // What a background pass landing looks like on the next refresh.
        seed_match(&state, 3, false).await;
        let body = text(page().await).await;
        assert!(body.contains("This Weekend: 2 teams · 3 matches, 1 played"));
    }

    // ── Error pages (U10) ───────────────────────────────────────────────────

    /// Send `request` to `app` with the given `Accept`, and read back the status,
    /// the content type, and the body.
    async fn fetch(
        app: Router,
        request: axum::http::request::Builder,
        accept: &str,
        body: &str,
    ) -> (StatusCode, String, String) {
        let response = app
            .oneshot(
                request
                    .header(header::ACCEPT, accept)
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .expect("request");
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        (status, content_type, text(response).await)
    }

    fn form_post(uri: &str) -> axum::http::request::Builder {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
    }

    #[tokio::test]
    async fn every_dead_end_a_browser_reaches_is_a_page_with_the_nav() {
        let state = migrated_state().await;
        let cases = [
            // A mistyped link or an old bookmark.
            (
                Request::get("/submision"),
                "",
                StatusCode::NOT_FOUND,
                "Page not found",
            ),
            // Reopening the address a failed sign-in left in the address bar.
            (
                Request::get("/api/auth/login"),
                "",
                StatusCode::METHOD_NOT_ALLOWED,
                "Nothing to show here",
            ),
            // A form from before a field was added.
            (
                form_post("/api/auth/login"),
                "email=a%40b.c",
                StatusCode::UNPROCESSABLE_ENTITY,
                "That did not work",
            ),
            // A body that is not a form at all.
            (
                Request::post("/api/auth/signup").header(header::CONTENT_TYPE, "text/plain"),
                "x",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "That did not work",
            ),
            // A missing file opened straight in the address bar.
            (
                Request::get("/static/js/gone.js"),
                "",
                StatusCode::NOT_FOUND,
                "Page not found",
            ),
        ];

        for (request, body, status, heading) in cases {
            let (got, content_type, page) =
                fetch(router(state.clone()), request, BROWSER_ACCEPT, body).await;
            assert_eq!(got, status, "{page}");
            assert!(
                content_type.starts_with("text/html"),
                "{status}: {content_type}"
            );
            assert!(
                page.contains(&format!("<h1>{heading}</h1>")),
                "{status}: {page}"
            );
            assert!(page.contains(r#"<header class="nav">"#), "{status}");
            assert!(
                page.contains(r#"href="/sign-in""#),
                "{status}: signed out, so offer sign-in"
            );
            assert!(
                !page.contains("Failed to deserialize"),
                "axum's text goes to the log"
            );
            assert!(!page.contains("Form requests must"));
        }
    }

    #[tokio::test]
    async fn a_405_page_keeps_the_allow_header() {
        let state = migrated_state().await;
        let response = router(state)
            .oneshot(
                Request::get("/api/auth/login")
                    .header(header::ACCEPT, BROWSER_ACCEPT)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("request");
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers()[header::ALLOW], "POST");
    }

    #[tokio::test]
    async fn a_signed_in_scout_keeps_their_nav_on_an_error_page() {
        let state = migrated_state().await;
        let cookie = signed_up(&state).await;
        // Where a failed save leaves the address bar.
        let request = Request::get("/api/submission").header(header::COOKIE, &cookie);

        let (status, _, page) = fetch(router(state), request, BROWSER_ACCEPT, "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert!(page.contains("Sign out"), "{page}");
        assert!(
            page.contains(r#"href="/submission""#),
            "the Scout tab, to go back"
        );
        assert!(page.contains("405 · /api/submission"));
    }

    #[tokio::test]
    async fn scripts_and_asset_loads_get_errors_as_they_were() {
        let state = migrated_state().await;

        let (status, content_type, body) =
            fetch(router(state.clone()), Request::get("/nope"), "*/*", "").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!content_type.starts_with("text/html"));
        assert!(body.is_empty());

        // What a <script src> for a missing file sends.
        let (status, _, body) = fetch(
            router(state.clone()),
            Request::get("/static/js/gone.js"),
            "*/*",
            "",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.is_empty());

        // A script can still read why its post was refused.
        let (status, _, body) = fetch(
            router(state),
            form_post("/api/auth/login"),
            "*/*",
            "email=a%40b.c",
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body.contains("missing field `password`"), "{body}");
    }

    /// Three routes that fail in ways no real route does yet, behind the same
    /// layer as the real router.
    fn app_with_faults(state: AppState) -> Router {
        async fn boom() -> impl IntoResponse {
            (StatusCode::INTERNAL_SERVER_ERROR, "pool timed out")
        }
        async fn own() -> impl IntoResponse {
            (StatusCode::CONFLICT, Html("<p>already saved</p>"))
        }
        async fn sized() -> impl IntoResponse {
            (
                StatusCode::BAD_REQUEST,
                [(header::CONTENT_LENGTH, "4")],
                "nope",
            )
        }
        Router::new()
            .route("/boom", axum::routing::get(boom))
            .route("/own", axum::routing::get(own))
            .route("/sized", axum::routing::get(sized))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                crate::errors::html_errors,
            ))
            .with_state(state)
    }

    #[tokio::test]
    async fn a_fault_in_a_handler_is_the_error_page_and_internals_stay_in_the_log() {
        let app = app_with_faults(migrated_state().await);
        let (status, content_type, page) =
            fetch(app, Request::get("/boom"), BROWSER_ACCEPT, "").await;

        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(content_type.starts_with("text/html"));
        assert!(page.contains("<h1>Something went wrong</h1>"), "{page}");
        assert!(!page.contains("pool timed out"));
    }

    #[tokio::test]
    async fn an_error_that_is_already_a_page_is_left_alone() {
        let app = app_with_faults(migrated_state().await);
        let (status, _, page) = fetch(app, Request::get("/own"), BROWSER_ACCEPT, "").await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(page, "<p>already saved</p>");
    }

    #[tokio::test]
    async fn a_length_set_for_the_replaced_body_is_not_sent_with_the_page() {
        // Hyper trusts an explicit Content-Length, so a stale one would cut the
        // page off after four bytes.
        let app = app_with_faults(migrated_state().await);
        let response = app
            .oneshot(
                Request::get("/sized")
                    .header(header::ACCEPT, BROWSER_ACCEPT)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .expect("request");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let length = response.headers().get(header::CONTENT_LENGTH).cloned();
        let page = text(response).await;
        assert!(page.contains("<h1>That did not work</h1>"));
        // axum fills in the length of whatever body leaves the layer.
        assert_eq!(length.expect("length"), page.len().to_string().as_str());
    }

    // ── Upstream bundles (S5) ───────────────────────────────────────────────

    /// A bundle as a client would push it: one TBA response, `body`, for
    /// `path`, as row `seq` of the log `phone-1`.
    async fn bundle_bytes(dir: &std::path::Path, seq: i64, path: &str, body: &str) -> Vec<u8> {
        let file = dir.join(format!("bundle-{seq}.sqlite"));
        let conn = tt_repo_sqlite::rusqlite::Connection::open(&file).unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL); \
             INSERT INTO meta VALUES ('format', '1'), ('log', 'phone-1'); \
             CREATE TABLE upstream (seq INTEGER PRIMARY KEY, api TEXT NOT NULL, \
               path TEXT NOT NULL, etag TEXT, body TEXT NOT NULL, fetched_at TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO upstream VALUES (?, 'tba', ?, NULL, ?, ?)",
            (seq, path, body, chrono::Utc::now().to_rfc3339()),
        )
        .unwrap();
        drop(conn);
        std::fs::read(&file).unwrap()
    }

    async fn push_bundle(
        state: &AppState,
        query: &str,
        bytes: Vec<u8>,
        cookie: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(format!("/api/sync/bundle{query}"))
            .header(header::CONTENT_TYPE, "application/vnd.sqlite3");
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        let response = router(state.clone())
            .oneshot(req.body(Body::from(bytes)).unwrap())
            .await
            .expect("request");
        let status = response.status();
        let body = serde_json::from_str(&text(response).await).unwrap_or_default();
        (status, body)
    }

    #[tokio::test]
    async fn a_lead_scouts_bundle_lands_once_is_applied_and_named_on_their_page() {
        // A file, not memory: ATTACH on an in-memory database attaches an
        // empty one.
        let dir = std::env::temp_dir().join(format!("tt-web-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo =
            SqliteRepo::connect(&format!("sqlite://{}", dir.join("pi.db").display())).unwrap();
        tt_repo_sqlite::migrate::apply(&repo).await.unwrap();
        let state = AppState {
            repo: Arc::new(repo),
            season: Arc::new(season::current_season().expect("embedded schema")),
            upstream: Arc::new(Upstream::disabled()),
            snapshots: Default::default(),
            tokens: Default::default(),
        };
        let lead = signed_up(&state).await; // the first account, an admin
        let kim = with_kim(&state).await;
        let event = tt_core::records::Event {
            key: "2026mslr".into(),
            name: "Magnolia".into(),
            location: None,
            timezone: None,
            start_date: None,
            end_date: None,
            event_code: None,
            event_type: None,
            district_key: None,
            week: None,
        };
        state
            .repo
            .upsert_event(&event, chrono::Utc::now())
            .await
            .unwrap();
        let matches = r#"[{"key":"2026mslr_qm1","comp_level":"qm","set_number":1,
            "match_number":1,"alliances":{"red":{"score":40,"team_keys":[]},
            "blue":{"score":30,"team_keys":[]}},"winning_alliance":"red"}]"#;
        let bytes = bundle_bytes(&dir, 1, "/event/2026mslr/matches", matches).await;

        // Refused, as status codes a client can act on, never a redirect.
        let (status, _) = push_bundle(&state, "", bytes.clone(), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, body) = push_bundle(&state, "", bytes.clone(), Some(&kim)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let old = format!("?schema={}", tt_repo_sqlite::migrate::latest() - 1);
        let (status, body) = push_bundle(&state, &old, bytes.clone(), Some(&lead)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["action"], "reload");
        let (status, body) = push_bundle(&state, "", b"rankings".to_vec(), Some(&lead)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"], "that is not a SQLite file");

        let (status, body) = push_bundle(&state, "", bytes.clone(), Some(&lead)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["appended"], 1);
        assert_eq!(body["applied"]["matches"], 1, "{body}");
        assert_eq!(body["cursor"], 1);
        let stored = state.repo.match_by_key("2026mslr_qm1").await.unwrap();
        assert_eq!(stored.expect("applied").red_score, Some(40));

        let (status, body) = push_bundle(&state, "", bytes, Some(&lead)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["read"], 0, "the same bundle again is nothing new");

        let page = text(get(&state, "/lead-scout", Some(&lead)).await).await;
        assert!(page.contains("<dt>Last bundle</dt>"), "{page}");
        assert!(page.contains("Sam, just now: nothing new"), "{page}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_fresh_device_downloads_a_database_of_what_it_may_see_and_where_to_pull_from() {
        // S10. A file, not memory: VACUUM INTO from an in-memory database
        // writes to memory too. Sam (10101) notes on 254; Kim is on 254.
        let dir = std::env::temp_dir().join(format!("tt-web-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo =
            SqliteRepo::connect(&format!("sqlite://{}", dir.join("pi.db").display())).unwrap();
        tt_repo_sqlite::migrate::apply(&repo).await.unwrap();
        let state = AppState {
            repo: Arc::new(repo),
            season: Arc::new(season::current_season().expect("embedded schema")),
            upstream: Arc::new(Upstream::disabled()),
            snapshots: Default::default(),
            tokens: Default::default(),
        };
        seed_event(&state, "2026now", "This Weekend", (-1, 1), &[10101, 254]).await;
        seed_match(&state, 2, false).await;
        let sam = format!("{}; {DEVICE}", signed_up(&state).await);
        post(&state, "/api/device/heartbeat", "", Some(&sam)).await;
        post(
            &state,
            "/api/submission?event=2026now",
            &observation_form(254, RECORD_ID, GOOD_ANSWERS),
            Some(&sam),
        )
        .await;
        let response = post(
            &state,
            "/api/auth/signup",
            "name=Kim&email=kim%40example.com&team_number=254&password=longenough1&confirm_password=longenough1",
            None,
        )
        .await;
        let kim = session_cookie_from(&response).expect("kim");
        let (changes, upstream) = state.repo.log_heads().await.unwrap();
        assert!(changes > 0, "the observation is in the log");

        let uri = "/api/sync/snapshot?event=2026now";
        let response = get(&state, uri, Some(&kim)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let header = |name: &str| response.headers()[name].to_str().unwrap().to_string();
        assert_eq!(header("content-type"), "application/vnd.sqlite3");
        assert_eq!(header("cache-control"), "private, no-store");
        assert_eq!(header("x-sync-cursor"), format!("{changes}-{upstream}"));
        let file = bytes(response).await;
        assert!(file.starts_with(b"SQLite format 3\0"));
        let has = |file: &[u8], text: &str| file.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(has(&file, RECORD_ID), "Sam's observation is in it");
        assert!(
            !has(&file, "tippy on the ramp"),
            "but not Sam's team's notes"
        );
        assert!(!has(&file, "sam@example.com"), "and no accounts");

        let ours = bytes(get(&state, uri, Some(&sam)).await).await;
        assert!(
            has(&ours, "tippy on the ramp"),
            "Sam's team reads its notes"
        );
        assert_eq!(
            bytes(get(&state, uri, Some(&kim)).await).await,
            file,
            "the same viewer and events within a minute get the same file"
        );

        let ahead = format!("{uri}&schema={}", tt_repo_sqlite::migrate::latest() + 1);
        assert_eq!(
            get(&state, &ahead, Some(&kim)).await.status(),
            StatusCode::CONFLICT
        );
        assert_ne!(get(&state, uri, None).await.status(), StatusCode::OK);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Seeding the schedule by hand (F3) ────────────────────────────────────

    const REHEARSAL: &str = include_str!("../../../docs/ftc/FTC_BETA_REHEARSAL_SCHEDULE.csv");

    fn schedule_form(code: &str, schedule: &str, roster: &str) -> String {
        form_urlencoded::Serializer::new(String::new())
            .append_pair("code", code)
            .append_pair("name", "Dress Rehearsal")
            .append_pair("timezone", "America/Detroit")
            .append_pair("date", "")
            .append_pair("schedule", schedule)
            .append_pair("roster", roster)
            .finish()
    }

    async fn import(state: &AppState, cookie: &str, schedule: &str) -> String {
        let response = post(
            state,
            "/api/schedule/import",
            &schedule_form("REHEARSE", schedule, ""),
            Some(cookie),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        text(response).await
    }

    #[tokio::test]
    async fn a_scout_cannot_seed_the_schedule() {
        let state = migrated_state().await;
        signed_up(&state).await;
        let kim = with_kim(&state).await;
        let response = post(
            &state,
            "/api/schedule/import",
            &schedule_form("REHEARSE", REHEARSAL, ""),
            Some(&kim),
        )
        .await;
        assert_ne!(response.status(), StatusCode::OK);
        assert!(state.repo.list_events().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_malformed_schedule_is_refused_row_by_row_and_nothing_is_imported() {
        let state = migrated_state().await;
        let admin = signed_up(&state).await;
        let page = text(get(&state, "/lead-scout/schedule", Some(&admin)).await).await;
        assert!(
            page.contains("match,red1,red2,blue1,blue2"),
            "the header is shown"
        );

        let bad = "match,red1,red2,blue1,blue2\n\
                   1,10001,10002,10003,10004\n\
                   2,10001,10002\n\
                   3,10001,ten,10003,10004\n\
                   4,10001,10002,10003,10003\n\
                   1,10005,10006,10007,10008\n";
        let body = import(&state, &admin, bad).await;
        assert!(body.contains("Nothing was imported."), "{body}");
        for line in [
            "Line 3: expected 5 columns",
            "Line 4 (Q3): red2 “ten” is not a team number.",
            "Line 5 (Q4): team 10003 is in the match twice (blue1 and blue2).",
            "Line 6 (Q1): match 1 is already on line 2.",
        ] {
            assert!(body.contains(line), "{line} missing from {body}");
        }
        assert!(
            body.contains("3,10001,ten,10003,10004"),
            "the text comes back as typed"
        );

        let body = post(
            &state,
            "/api/schedule/import",
            &schedule_form("REHEARSE", REHEARSAL, "10001,Alpha\n10002\n"),
            Some(&admin),
        )
        .await;
        let body = text(body).await;
        assert!(
            body.contains("team 10006 (red2) is not on the roster."),
            "{body}"
        );
        assert!(state.repo.list_events().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_rehearsal_schedule_imports_like_a_sync_and_names_its_surrogates() {
        let state = migrated_state().await;
        let admin = signed_up(&state).await;
        let body = import(&state, &admin, REHEARSAL).await;
        assert!(
            body.contains("Imported 16 matches and 12 teams for Dress Rehearsal."),
            "{body}"
        );
        assert!(body.contains("Surrogates (3)"), "{body}");
        for slot in ["Q4 blue1: 10002", "Q7 blue2: 10009", "Q8 blue2: 10012"] {
            assert!(body.contains(slot), "{slot}");
        }

        let event = state
            .repo
            .event("2026rehearse")
            .await
            .unwrap()
            .expect("event");
        assert_eq!(event.timezone.as_deref(), Some("America/Detroit"));
        assert!(event.start_date.is_some());
        assert_eq!(
            state.repo.event_teams("2026rehearse").await.unwrap().len(),
            12
        );
        let matches = state.repo.event_matches("2026rehearse").await.unwrap();
        assert_eq!(matches.len(), 16);
        assert_eq!(matches[3].blue, [Some(10002), Some(10005)]);
        assert!(matches.iter().all(|m| !m.played));
        // Through the upstream log, as a sync's would: what tablets pull.
        let logged = state
            .repo
            .latest_upstream("tba", "/event/2026rehearse/matches")
            .await
            .unwrap()
            .expect("logged");
        assert!(logged.entry.body.contains("frc10002"));

        let page = text(get(&state, "/lead-scout?event=2026rehearse", Some(&admin)).await).await;
        assert!(page.contains("/lead-scout/schedule?event=2026rehearse"));
        let page = text(
            get(
                &state,
                "/lead-scout/schedule?event=2026rehearse",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(
            page.contains(r#"value="REHEARSE""#),
            "the event fills the form"
        );
        assert!(
            page.contains("4,10007,10008,10002,10005"),
            "the stored schedule is shown"
        );
    }

    #[tokio::test]
    async fn a_reimport_replaces_the_schedule_and_keeps_the_observations() {
        let state = migrated_state().await;
        let admin = format!("{}; {DEVICE}", signed_up(&state).await);
        post(&state, "/api/device/heartbeat", "", Some(&admin)).await;
        import(&state, &admin, REHEARSAL).await;

        // Q15 is watched, then dropped; Q16 is dropped unwatched.
        let response = post(
            &state,
            "/api/submission?event=2026rehearse",
            &format!("match=2026rehearse_qm15&team=10007&record_id={RECORD_ID}&{GOOD_ANSWERS}"),
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let response = post(
            &state,
            "/api/assignments/auto?event=2026rehearse",
            "assignee=u%3A1&matches=",
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let before = stored_assignments(&state).await;
        assert!(before.iter().any(|a| a.0 == "2026rehearse_qm1"));

        // The day's change: Q1 reshuffled, Q15 and Q16 gone.
        let changed: String = REHEARSAL
            .lines()
            .filter(|l| !l.starts_with("15,") && !l.starts_with("16,"))
            .map(|l| {
                if l.starts_with("1,") {
                    "1,10012,10011,10010,10009".to_string()
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let body = import(&state, &admin, &changed).await;
        assert!(body.contains("Imported 14 matches"), "{body}");
        assert!(
            body.contains("Removed 1 match no longer on the schedule."),
            "{body}"
        );
        assert!(body.contains("Kept Q15"), "{body}");
        assert!(body.contains("1 observation"), "{body}");

        let q1 = state
            .repo
            .match_by_key("2026rehearse_qm1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(q1.red, [Some(10012), Some(10011)]);
        assert!(
            state
                .repo
                .match_by_key("2026rehearse_qm16")
                .await
                .unwrap()
                .is_none()
        );
        let observations: i64 = state
            .repo
            .with(|c| c.query_row("SELECT COUNT(*) FROM observations", [], |row| row.get(0)))
            .unwrap();
        assert_eq!(observations, 1, "the observation survives");
        // Nobody is left assigned to a robot that is no longer in its match.
        for (match_key, team, ..) in stored_assignments(&state).await {
            let m = state
                .repo
                .match_by_key(&match_key)
                .await
                .unwrap()
                .expect("match");
            assert!(m.teams().any(|t| t == team), "{match_key} {team}");
        }

        // And auto-assign hands the new Q1 out.
        post(
            &state,
            "/api/assignments/auto?event=2026rehearse",
            "assignee=u%3A1&matches=",
            Some(&admin),
        )
        .await;
        let after = stored_assignments(&state).await;
        let q1: Vec<_> = after.iter().filter(|a| a.0 == "2026rehearse_qm1").collect();
        assert_eq!(q1.len(), 1, "{after:?}");
        assert!([10012, 10011, 10010, 10009].contains(&q1[0].1));
    }

    // ── Pulling from FTC Events (F7) ─────────────────────────────────────────

    #[tokio::test]
    async fn without_an_ftc_key_there_is_no_pull_and_nothing_is_requested() {
        let state = migrated_state().await;
        let admin = signed_up(&state).await;
        let page = text(get(&state, "/lead-scout/schedule", Some(&admin)).await).await;
        assert!(!page.contains("Pull from FTC Events"), "{page}");

        let body = text(post(&state, "/api/ftc/pull", "", Some(&admin)).await).await;
        assert!(body.contains("No FTC Events API key is set"), "{body}");
        assert!(state.repo.list_events().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_lead_scout_pulls_from_ftc_events_and_a_repull_keeps_observed_matches() {
        use crate::upstream::test_support::{FTC_SCHEDULE, ftc_stub};
        let stub = ftc_stub().await;
        let mut state = migrated_state().await;
        state.upstream = Arc::new(Upstream::disabled().with_ftc(Some(stub.client())));
        let admin = format!("{}; {DEVICE}", signed_up(&state).await);
        post(&state, "/api/device/heartbeat", "", Some(&admin)).await;

        let kim = with_kim(&state).await;
        let response = post(&state, "/api/ftc/pull", "", Some(&kim)).await;
        assert_ne!(response.status(), StatusCode::OK, "a scout cannot pull");
        assert_eq!(stub.calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        let page = text(get(&state, "/lead-scout/schedule", Some(&admin)).await).await;
        assert!(page.contains("Pull from FTC Events"));
        let body = text(post(&state, "/api/ftc/pull", "", Some(&admin)).await).await;
        assert!(
            body.contains(
                "Pulled 11 teams, 6 matches (1 played), and 11 rankings for Athens \
                 Qualifier from FTC Events."
            ),
            "{body}"
        );
        assert!(body.contains("Q6 blue1: 19459"), "the surrogate is named");
        assert_eq!(
            state.repo.event_matches("2026usalatq").await.unwrap().len(),
            6
        );

        // Q5 is watched.
        let response = post(
            &state,
            "/api/submission?event=2026usalatq",
            &format!("match=2026usalatq_qm5&team=24378&record_id={RECORD_ID}&{GOOD_ANSWERS}"),
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);

        let body =
            text(post(&state, "/api/ftc/pull?event=2026usalatq", "", Some(&admin)).await).await;
        assert!(
            body.contains("Nothing has changed at FTC Events since the last pull"),
            "{body}"
        );

        // FTC drops Q5 and Q6.
        let mut schedule: serde_json::Value = serde_json::from_str(FTC_SCHEDULE).unwrap();
        schedule["schedule"]
            .as_array_mut()
            .unwrap()
            .retain(|m| m["matchNumber"].as_i64() < Some(5));
        stub.set_schedule(schedule.to_string());
        let body =
            text(post(&state, "/api/ftc/pull?event=2026usalatq", "", Some(&admin)).await).await;
        assert!(body.contains("4 matches"), "{body}");
        assert!(
            body.contains("Removed 1 match no longer on the schedule."),
            "{body}"
        );
        assert!(body.contains("Kept Q5"), "{body}");
        assert!(
            state
                .repo
                .match_by_key("2026usalatq_qm5")
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            state
                .repo
                .match_by_key("2026usalatq_qm6")
                .await
                .unwrap()
                .is_none()
        );
        let observations: i64 = state
            .repo
            .with(|c| c.query_row("SELECT COUNT(*) FROM observations", [], |row| row.get(0)))
            .unwrap();
        assert_eq!(observations, 1, "the observation survives");
    }

    // ── FRC's pages fed by FTC Events (F10) ─────────────────────────────────

    #[tokio::test]
    async fn sync_now_pulls_from_ftc_events_and_the_coach_sees_oprs_worked_out_from_the_results() {
        use crate::upstream::test_support::{FTC_SCHEDULE, ftc_stub};
        use std::sync::atomic::Ordering;

        // Every qualification played, each alliance scoring exactly what its
        // robots are worth; Q2's red was also given 7 foul points.
        let worth = |team: i64| match team {
            7842 => 10,
            18664 => 20,
            19459 => 30,
            21830 => 40,
            24148 => 15,
            24378 => 25,
            25114 => 35,
            27305 => 45,
            30403 => 12,
            31017 => 22,
            35722 => 32,
            other => panic!("{other} is not in the fixture"),
        };
        let mut schedule: serde_json::Value = serde_json::from_str(FTC_SCHEDULE).unwrap();
        for m in schedule["schedule"].as_array_mut().unwrap() {
            let sum = |color: &str| -> i64 {
                m["teams"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|t| t["station"].as_str().unwrap().starts_with(color))
                    .map(|t| worth(t["teamNumber"].as_i64().unwrap()))
                    .sum()
            };
            let (red, blue) = (sum("Red"), sum("Blue"));
            let foul = if m["matchNumber"] == 2 { 7 } else { 0 };
            m["scoreRedFinal"] = (red + foul).into();
            m["scoreRedFoul"] = foul.into();
            m["scoreBlueFinal"] = blue.into();
            m["scoreBlueFoul"] = 0.into();
        }

        // As this build boots with a key: FIRST and TBA off, FTC Events on.
        let stub = ftc_stub().await;
        stub.set_schedule(schedule.to_string());
        let mut state = migrated_state().await;
        state.upstream = Arc::new(Upstream::off().with_ftc(Some(stub.client())));
        let admin = signed_up(&state).await;

        let page = text(get(&state, "/lead-scout", Some(&admin)).await).await;
        assert!(page.contains("FTC Events data"), "{page}");
        assert!(page.contains("Sync now"));
        assert!(!page.contains("Blue Alliance"));
        assert_eq!(stub.calls.load(Ordering::SeqCst), 0, "nothing until asked");

        let body = text(sync_request(&state, BROWSER_ACCEPT, Some(&admin)).await).await;
        assert!(
            body.contains(
                "Pulled 11 teams, 6 matches (6 played), and 11 rankings for Athens Qualifier \
                 from FTC Events."
            ),
            "{body}"
        );
        assert!(
            body.contains("Worked out OPR, DPR, and CCWM for 11 teams from 6 played matches."),
            "{body}"
        );

        let stats = state.repo.event_stats("2026usalatq").await.unwrap();
        assert_eq!(stats.len(), 11);
        for s in &stats {
            let opr = s.opr.expect("an OPR for everyone");
            let want = worth(i64::from(s.team_number)) as f64;
            assert!(
                (opr - want).abs() < 1e-6,
                "{}: {opr}, not {want}",
                s.team_number
            );
            let (dpr, ccwm) = (s.dpr.expect("a DPR"), s.ccwm.expect("a CCWM"));
            assert!((ccwm - (opr - dpr)).abs() < 1e-6);
        }
        let first = stats.iter().find(|s| s.team_number == 7842).unwrap();
        assert_eq!(
            (first.rank, first.wins),
            (Some(1), Some(1)),
            "FTC's ranking"
        );

        // The rankings page says where Rank came from.
        let rankings = text(
            get(
                &state,
                "/lead-scout/rankings?event=2026usalatq",
                Some(&admin),
            )
            .await,
        )
        .await;
        assert!(
            rankings.contains("Rank comes from FTC Events, last updated just now."),
            "{rankings}"
        );

        // The drive coach for 7842: Q1 with 18664, against 19459 and 21830.
        state
            .repo
            .with(|c| c.execute("UPDATE users SET team_number = 7842", []))
            .unwrap();
        let coach = text(get(&state, "/drive-coach?event=2026usalatq", Some(&admin)).await).await;
        assert!(coach.contains("<h1>Drive Coach · 7842</h1>"), "{coach}");
        assert!(coach.contains("With · red · OPR 30.0"), "{coach}");
        assert!(coach.contains("Against · blue · OPR 70.0"), "{coach}");
        assert!(coach.contains("OPR 10.0 · DPR"), "{coach}");
        assert!(
            coach.contains("OPR and DPR as worked out from FTC Events results just now."),
            "{coach}"
        );

        // A re-pull with nothing new leaves them as they are.
        let body = text(sync_request(&state, BROWSER_ACCEPT, Some(&admin)).await).await;
        assert!(
            body.contains("Nothing has changed at FTC Events since the last pull"),
            "{body}"
        );
        assert!(!body.contains("Worked out OPR"));
        assert_eq!(state.repo.event_stats("2026usalatq").await.unwrap(), stats);
    }

    #[tokio::test]
    async fn with_one_match_played_the_oprs_stay_empty_and_typed_ranks_are_kept() {
        use crate::upstream::test_support::ftc_stub;

        let stub = ftc_stub().await;
        let mut state = migrated_state().await;
        state.upstream = Arc::new(Upstream::off().with_ftc(Some(stub.client())));
        let admin = signed_up(&state).await;

        let body = text(post(&state, "/api/ftc/pull", "", Some(&admin)).await).await;
        assert!(
            body.contains(
                "OPR, DPR, and CCWM stay empty until enough matches are played: 1 so far."
            ),
            "{body}"
        );
        let stats = state.repo.event_stats("2026usalatq").await.unwrap();
        assert!(stats.iter().all(|s| s.opr.is_none() && s.dpr.is_none()));

        // Typed in off the audience display, then a new schedule: the typed
        // ranks stay, since FTC's rankings did not change.
        let response = post(
            &state,
            "/api/rankings/manual?event=2026usalatq",
            "standings=21830%0A7842",
            Some(&admin),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let mut schedule: serde_json::Value =
            serde_json::from_str(crate::upstream::test_support::FTC_SCHEDULE).unwrap();
        schedule["schedule"][1]["scoreRedFinal"] = 20.into();
        schedule["schedule"][1]["scoreBlueFinal"] = 30.into();
        stub.set_schedule(schedule.to_string());
        let body = text(post(&state, "/api/ftc/pull", "", Some(&admin)).await).await;
        assert!(body.contains("2 so far."), "{body}");
        let typed = state
            .repo
            .team_stats("2026usalatq", 21830)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(typed.rank, Some(1), "{typed:?}");
    }
}

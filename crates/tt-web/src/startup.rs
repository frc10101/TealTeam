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
//!   7. Bind and serve. Failure to bind is fatal -- there is nothing to serve on.

use anyhow::Context;
use axum::Router;
use axum::extract::State;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use std::sync::Arc;
use tracing::{info, warn};
use tt_model::season::{self, SeasonSchema};
use tt_storage::SqliteRepo;
use tt_storage::{Health, Repo};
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
}

/// Steps 1-3, shared by every command.
fn prepare() -> anyhow::Result<Config> {
    // 1-2. Config comes before tracing is configured, so early failures print to
    // stderr rather than vanishing. Tracing then picks up RUST_LOG from the same
    // .env files.
    config::load_dotenv_files();
    init_tracing();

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
            // configuration -- see tt_storage::migrate.
            tt_storage::migrate::apply(repo.pool())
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
        let (recorder, _journal) = tt_official_data::journal::journal(repo.clone());
        upstream = upstream.recording(recorder);
    }
    let state = AppState {
        repo,
        season: Arc::new(season),
        upstream: Arc::new(upstream),
    };

    // 6. Only with storage up. When it is down, migrations did not run and a
    // sync would have no tables to write to.
    if storage_ready {
        upstream::spawn(
            state.repo.clone(),
            state.upstream.clone(),
            config.first_sync_on_boot,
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
    tt_storage::migrate::apply(repo.pool())
        .await
        .context("applying migrations")?;

    let repo = Arc::new(repo);
    let (recorder, journal) = tt_official_data::journal::journal(repo.clone());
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
    match tt_storage::storage::locate(url) {
        Some(at) if at.on_sd_card() => warn!(
            "database is at {} -- an SD card wears out under a database's writes \
             and fails mid-event. Move it to the machine's own disk: docs/guides/EVENT_SETUP.md",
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

    Router::new()
        // Pages
        .route("/", get(handlers::home))
        .route("/sign-in", get(handlers::sign_in_page))
        .route("/sign-up", get(handlers::sign_up_page))
        .route("/account", get(handlers::account))
        .route("/help", get(handlers::help))
        .route("/ca.crt", get(crate::tls::ca_certificate))
        .route("/submission", get(handlers::submission))
        .route("/submission/mine", get(handlers::my_submissions))
        .route("/paper", get(handlers::paper))
        .route("/teams", get(handlers::team))
        .route("/notes", get(handlers::notes))
        .route("/graph", get(handlers::graph))
        .route("/compare", get(handlers::compare))
        .route("/lead-scout", get(handlers::lead_scout))
        .route("/lead-scout/assignments", get(handlers::assignments))
        .route("/lead-scout/submissions/{id}", get(handlers::review_page))
        .route("/lead-scout/rankings", get(handlers::rankings))
        .route("/lead-scout/rankings/enter", get(handlers::rankings_entry))
        .route("/lead-scout/weights", get(handlers::weights))
        .route("/drive-coach", get(handlers::drive_coach))
        .route("/pick-list", get(handlers::pick_list))
        .route("/admin/db", get(handlers::admin_db))
        .route("/admin/users", get(handlers::admin_users))
        // Forms
        .route("/api/auth/login", post(handlers::login))
        .route("/api/auth/signup", post(handlers::signup))
        .route("/api/auth/logout", post(handlers::logout))
        .route(
            "/api/account/change-password",
            post(handlers::change_password),
        )
        .route("/api/submission", post(handlers::submit_observation))
        .route("/api/device/heartbeat", post(handlers::device_heartbeat))
        .route("/api/frc/sync", post(handlers::manual_sync))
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
        .route("/api/pick-list", post(handlers::change_pick_list))
        .route(
            "/api/pick-list/doc",
            get(handlers::pick_list_doc).post(handlers::merge_pick_list),
        )
        .route("/api/sync/pull", get(crate::sync::pull))
        .route("/api/offline/pages", get(crate::saved::list))
        .route("/api/sync/stream", get(crate::sync::stream))
        .route("/api/weights/reset", post(handlers::reset_weights))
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
        // The service worker and the page it falls back to.
        .route("/sw.js", get(crate::shell::service_worker))
        .route("/offline", get(crate::shell::offline_page))
        .route("/health", get(health_json))
        .route("/status", get(health_page))
        // Compiled in (P5): the binary is the whole deploy.
        .route("/static/{*path}", get(crate::assets::serve))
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
    // sqlx logs every statement at INFO, which buries everything else.
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod flow_tests;

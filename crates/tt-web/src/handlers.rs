//! Page and form handlers.
//!
//! Two conventions, both carried forward deliberately:
//!
//! * **Access control is in the signature.** A handler that takes [`LeadScout`]
//!   cannot be reached without the role, because the extractor refuses to build.
//!   No handler re-checks role flags in its body (REBUILD_SPEC.md 12.4).
//!
//! * **Failed forms re-render with the input preserved.** Redirecting to an
//!   empty form loses what someone typed, which on a phone in a gymnasium is the
//!   difference between fixing a typo and giving up.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Form, Path, Query, State};
use axum::http::header::{ACCEPT, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::Utc;
use serde::Deserialize;
use tt_core::user::{self, Roles};
use tt_repo::{NewUser, Repo};
use tt_templates::{
    AccountPage, HelpPage, LeadScoutPage, LinkChips, Nav, Page, SignInPage, SignUpPage,
};

use crate::accounts;
use crate::admin;
use crate::assignments::{self, GridParams};
use crate::auth::{
    Admin, Auth, Coach, LeadScout, MaybeAuth, SESSION_COOKIE, Strategist, clear_session_cookie,
    device_uuid, hash_password, new_session, session_cookie, verify_password,
};
use crate::events::{self, EventContext, EventParam};
use crate::handoff;
use crate::picklist;
use crate::ranking::{self, RankingParams};
use crate::refused::{self, ResolvedParam};
use crate::review::{self, ReviewedParam};
use crate::schedule;
use crate::scouting::{self, ScoutQuery};
use crate::standings;
use crate::startup::AppState;
use crate::teams::{self, TeamParam};
use crate::upstream::{self, ManualSync};

/// Shown instead of a specific reason when a login fails.
///
/// Identical for "no such account" and "wrong password", so the form cannot be
/// used to discover which email addresses are registered.
const LOGIN_FAILED: &str = "Invalid email or password";

/// Render a template, or return a 500 that says so.
pub(crate) fn html(page: impl Page) -> Response {
    match page.render_html() {
        Ok(body) => axum::response::Html(body).into_response(),
        Err(e) => {
            tracing::error!("render failed: {e}");
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Something went wrong rendering this page.",
            )
                .into_response()
        }
    }
}

pub(crate) async fn nav_for(state: &AppState, user: Option<&tt_core::user::User>) -> Nav {
    let mut nav = Nav::for_user(user, state.repo.health().await.is_ready());
    nav.version = crate::shell::page_version(state);
    // The chip's "N need review" (C10b): for a lead, every refused entry
    // waiting; for a scout, their own, which a lead has not got to yet.
    if let Some(user) = user.filter(|_| nav.storage_ready) {
        let scouter = (!nav.can_lead).then_some(user.id);
        match state.repo.open_refusal_count(scouter).await {
            Ok(count) => nav.link = LinkChips::new(count, nav.can_lead),
            Err(e) => tracing::warn!("counting refused entries for the chip: {e}"),
        }
    }
    nav
}

/// Nav with the event switcher, plus the event the page is about (U2).
pub(crate) async fn event_page(
    state: &AppState,
    user: Option<&tt_core::user::User>,
    requested: Option<&str>,
) -> (Nav, EventContext) {
    // Each event judged by its own calendar (Q5).
    let team = user.and_then(|u| u.team_number);
    let context = events::resolve(&*state.repo, team, requested, Utc::now()).await;
    let mut nav = nav_for(state, user).await;
    nav.event = context.switcher();
    (nav, context)
}

// ── Home ────────────────────────────────────────────────────────────────────

pub async fn home(
    State(state): State<AppState>,
    MaybeAuth(user): MaybeAuth,
    EventParam(requested): EventParam,
) -> Response {
    let (nav, context) = event_page(&state, user.as_ref(), requested.as_deref()).await;
    let team = user.as_ref().and_then(|u| u.team_number);
    html(tt_pages::home::page(&*state.repo, &state.season, nav, team, &context).await)
}

/// Why a team number was refused, in words: "positive" is wrong for one that
/// is merely too big to store.
pub(crate) fn team_number_problem(raw: &str) -> &'static str {
    let raw = raw.trim();
    let digits = !raw.is_empty() && raw.chars().all(|c| c.is_ascii_digit());
    if digits && !raw.trim_start_matches('0').is_empty() {
        "That team number is too large."
    } else {
        "Team number must be a whole number, 1 or more, such as 10101."
    }
}

// ── Sign in ─────────────────────────────────────────────────────────────────

/// `/sign-in?failed=1`: where a refused sign-in lands. The email is not
/// carried over: on a shared Chromebook it would sit in the history.
#[derive(Deserialize, Default)]
pub struct SignInParams {
    #[serde(default)]
    failed: Option<String>,
}

pub async fn sign_in_page(
    State(state): State<AppState>,
    MaybeAuth(user): MaybeAuth,
    Query(params): Query<SignInParams>,
) -> Response {
    if user.is_some() {
        return Redirect::to("/").into_response();
    }
    html(SignInPage {
        title: "Sign in".into(),
        nav: nav_for(&state, None).await,
        email: String::new(),
        error: if params.failed.is_some() {
            LOGIN_FAILED.into()
        } else {
            String::new()
        },
    })
}

#[derive(Deserialize)]
pub struct LoginForm {
    email: String,
    password: String,
}

pub async fn login(
    State(state): State<AppState>,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> Response {
    let email = user::normalize_email(&form.email);

    // Back to the sign-in page (post/redirect/get), not a page rendered at
    // /api/auth/login, where a reload offers to send the password again.
    // prep-event.sh tells the two 303s apart by this Location.
    let failed = || Redirect::to("/sign-in?failed=1").into_response();

    let credentials = match state.repo.credentials_by_email(&email).await {
        Ok(Some(c)) => c,
        Ok(None) => {
            // Hash anyway. Returning early here would make a missing account
            // measurably faster to reject than a wrong password, which leaks
            // exactly what the generic message is meant to hide.
            let _ = verify_password(&form.password, DUMMY_HASH);
            return failed();
        }
        Err(e) => {
            tracing::error!("login lookup failed: {e}");
            return failed();
        }
    };

    if !verify_password(&form.password, &credentials.password_hash) {
        return failed();
    }

    let session = new_session(credentials.user.id);
    let now = Utc::now();
    if let Err(e) = state.repo.create_session(&session, now).await {
        tracing::error!("creating session: {e}");
        return failed();
    }
    if let Err(e) = state.repo.record_login(credentials.user.id, now).await {
        // Not worth failing a login over.
        tracing::warn!("recording login time: {e}");
    }

    (jar.add(session_cookie(session.id)), Redirect::to("/")).into_response()
}

/// A real Argon2id hash of a value nobody will guess, used to burn the same CPU
/// time on a missing account as on a wrong password.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2E$\
                          A7oMTMYWIWKrCJcHrCFVJTnE+kVSJq4nAgLNqJNBLpQ";

// ── Sign up ─────────────────────────────────────────────────────────────────

pub async fn sign_up_page(State(state): State<AppState>, MaybeAuth(user): MaybeAuth) -> Response {
    if user.is_some() {
        return Redirect::to("/").into_response();
    }
    let first_account = !state.repo.has_any_user().await.unwrap_or(true);
    html(SignUpPage {
        title: "Create an account".into(),
        nav: nav_for(&state, None).await,
        name: String::new(),
        email: String::new(),
        team_number: String::new(),
        error: String::new(),
        first_account,
    })
}

#[derive(Deserialize)]
pub struct SignUpForm {
    name: String,
    email: String,
    #[serde(default)]
    team_number: String,
    password: String,
    confirm_password: String,
}

pub async fn signup(
    State(state): State<AppState>,
    jar: CookieJar,
    Form(form): Form<SignUpForm>,
) -> Response {
    let nav = nav_for(&state, None).await;
    let has_users = state.repo.has_any_user().await.unwrap_or(true);

    let reject = |message: String| {
        html(SignUpPage {
            title: "Create an account".into(),
            nav: nav.clone(),
            name: form.name.trim().to_string(),
            email: form.email.trim().to_string(),
            team_number: form.team_number.trim().to_string(),
            error: message,
            first_account: !has_users,
        })
    };

    let name = form.name.trim().to_string();
    if name.is_empty() {
        return reject("Your name is required.".into());
    }

    let email = match user::validate_email(&form.email) {
        Ok(e) => e,
        Err(_) => return reject("That email address does not look right.".into()),
    };

    let team_number = match user::validate_team_number(&form.team_number) {
        Ok(t) => t,
        Err(_) => return reject(team_number_problem(&form.team_number).into()),
    };

    if form.password != form.confirm_password {
        return reject("The two passwords do not match.".into());
    }
    if user::validate_password(&form.password).is_err() {
        return reject(format!(
            "Your password must be at least {} characters.",
            user::MIN_PASSWORD_LEN
        ));
    }

    let Ok(password_hash) = hash_password(&form.password) else {
        tracing::error!("hashing password failed");
        return reject("Could not create the account. Try again.".into());
    };

    // The first account on a fresh database is an administrator -- otherwise a
    // new deployment has nobody who can grant anybody anything.
    let roles = Roles {
        is_admin: !has_users,
        is_lead_scout: !has_users,
        is_coach: false,
    };

    let now = Utc::now();
    let created = state
        .repo
        .create_user(
            NewUser {
                email,
                name,
                password_hash,
                team_number,
                roles,
            },
            now,
        )
        .await;

    let created = match created {
        Ok(u) => u,
        Err(tt_repo::RepoError::Conflict { what }) => {
            return reject(format!("{what} already exists."));
        }
        Err(e) => {
            tracing::error!("creating user: {e}");
            return reject("Could not create the account. Try again.".into());
        }
    };

    let session = new_session(created.id);
    if let Err(e) = state.repo.create_session(&session, now).await {
        tracing::error!("creating session after signup: {e}");
        // The account exists; send them to sign in rather than pretending.
        return Redirect::to("/sign-in").into_response();
    }

    (jar.add(session_cookie(session.id)), Redirect::to("/")).into_response()
}

// ── Sign out ────────────────────────────────────────────────────────────────

pub async fn logout(State(state): State<AppState>, jar: CookieJar) -> Response {
    if let Some(cookie) = jar.get(SESSION_COOKIE)
        && let Err(e) = state.repo.delete_session(cookie.value()).await
    {
        // The cookie is cleared regardless: a scout signing out on a tablet with
        // no database must still stop being signed in on it.
        tracing::warn!("deleting session: {e}");
    }
    (jar.add(clear_session_cookie()), Redirect::to("/sign-in")).into_response()
}

// ── Account ─────────────────────────────────────────────────────────────────

fn account_page(nav: Nav, user: &tt_core::user::User, error: String, success: String) -> Response {
    html(AccountPage {
        title: "Account".into(),
        nav,
        user_name: user.name.clone(),
        user_email: user.email.clone(),
        team_display: match user.team_number {
            Some(n) => n.to_string(),
            None => "No team".into(),
        },
        role_labels: user.roles.labels(),
        error,
        success,
    })
}

/// `GET /help` (U5): public, so it reads the same signed in or out.
pub async fn help(
    State(state): State<AppState>,
    MaybeAuth(user): MaybeAuth,
    EventParam(requested): EventParam,
) -> Response {
    let (nav, _) = event_page(&state, user.as_ref(), requested.as_deref()).await;
    html(HelpPage {
        title: "Help".into(),
        nav,
    })
}

pub async fn account(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
) -> Response {
    let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
    account_page(nav, &user, String::new(), String::new())
}

#[derive(Deserialize)]
pub struct ChangePasswordForm {
    current_password: String,
    new_password: String,
    confirm_password: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    Auth(user): Auth,
    Form(form): Form<ChangePasswordForm>,
) -> Response {
    let nav = nav_for(&state, Some(&user)).await;
    let fail = |message: &str| account_page(nav.clone(), &user, message.into(), String::new());

    if form.new_password != form.confirm_password {
        return fail("The two new passwords do not match.");
    }
    if user::validate_password(&form.new_password).is_err() {
        return fail("New password must be at least 8 characters.");
    }
    if form.current_password == form.new_password {
        return fail("The new password must differ from the current one.");
    }

    let stored = match state.repo.password_hash(user.id).await {
        Ok(Some(h)) => h,
        _ => return fail("Could not change the password. Try again."),
    };
    if !verify_password(&form.current_password, &stored) {
        return fail("Current password is incorrect.");
    }

    let Ok(new_hash) = hash_password(&form.new_password) else {
        return fail("Could not change the password. Try again.");
    };
    if let Err(e) = state
        .repo
        .set_password_hash(user.id, &new_hash, Utc::now())
        .await
    {
        tracing::error!("updating password: {e}");
        return fail("Could not change the password. Try again.");
    }

    account_page(nav, &user, String::new(), "Password changed.".into())
}

// ── Device heartbeat (A5) ───────────────────────────────────────────────────

/// A clock measurement over a slower round trip than this is not kept: half
/// of it is the error bar (S12).
const MAX_CLOCK_RTT_MS: i64 = 10_000;

/// Record that a tablet is present.
///
/// Called by `static/js/device.js` on load and every 60 seconds. The device id
/// arrives in a cookie rather than a body because the server has to be able to
/// read it on ordinary page requests too -- `localStorage` is not visible
/// server-side.
///
/// Always answers 200, even when it could not record anything: a scout's tablet
/// going offline is normal, and a red error in their console helps nobody.
pub async fn device_heartbeat(
    State(state): State<AppState>,
    MaybeAuth(user): MaybeAuth,
    parts: axum::http::request::Parts,
) -> Response {
    let Some(uuid) = device_uuid(&parts.headers) else {
        return axum::Json(serde_json::json!({ "status": "no-device-id" })).into_response();
    };

    let now = Utc::now();
    match state.repo.touch_device(&uuid, user.as_ref(), now).await {
        Ok(device) => {
            // S12: the tablet's measurement from its previous heartbeat, kept
            // only when the round trip was short enough to trust.
            let param = |name: &str| {
                parts.uri.query().and_then(|q| {
                    q.split('&')
                        .filter_map(|pair| pair.split_once('='))
                        .find(|(k, _)| *k == name)
                        .and_then(|(_, v)| v.parse::<i64>().ok())
                })
            };
            if let (Some(offset), Some(rtt)) = (param("offset_ms"), param("rtt_ms"))
                && (0..=MAX_CLOCK_RTT_MS).contains(&rtt)
                && let Err(e) = state.repo.record_clock_offset(&uuid, offset, now).await
            {
                tracing::warn!("recording a tablet's clock: {e}");
            }
            axum::Json(serde_json::json!({
                "status": "ok",
                "device": device.display_name(),
                // For the tablet to measure its clock against (S12).
                "server_ms": now.timestamp_millis(),
            }))
            .into_response()
        }
        Err(e) => {
            tracing::warn!("device heartbeat failed: {e}");
            axum::Json(serde_json::json!({ "status": "not-recorded" })).into_response()
        }
    }
}

// ── Lead scout ──────────────────────────────────────────────────────────────

pub async fn lead_scout(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    reviewed: ReviewedParam,
    resolved: ResolvedParam,
) -> Response {
    let mut notice = reviewed.message();
    if notice.is_empty() {
        notice = resolved.message();
    }
    lead_scout_page(&state, &user, requested.as_deref(), None, notice).await
}

// ── Assignments (L1, L2) ────────────────────────────────────────────────────

/// `GET /lead-scout/assignments`: who scouts which robot in each match.
pub async fn assignments(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    params: GridParams,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(assignments::page(&state, nav, &context, &params, None, Vec::new()).await)
}

/// Answer an assignment change: a 303 back to the grid, or the grid again
/// with why it did not happen.
async fn assignment_outcome(
    state: &AppState,
    user: &tt_core::user::User,
    requested: Option<&str>,
    outcome: Result<String, Box<assignments::Refused>>,
) -> Response {
    match outcome {
        Ok(next) => Redirect::to(&next).into_response(),
        Err(refused) => {
            let refused = *refused;
            let event = refused.event_key.as_deref().or(requested);
            let (nav, context) = event_page(state, Some(user), event).await;
            html(
                assignments::page(
                    state,
                    nav,
                    &context,
                    &GridParams::default(),
                    refused.draft,
                    refused.errors,
                )
                .await,
            )
        }
    }
}

/// `POST /api/assignments/match`: set every robot of one match.
pub async fn save_match_assignments(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let outcome = assignments::save_match(&state, &user, &pairs).await;
    assignment_outcome(&state, &user, requested.as_deref(), outcome).await
}

/// `POST /api/assignments/clear-match`.
pub async fn clear_match_assignments(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let outcome = assignments::clear_match(&state, &user, &pairs).await;
    assignment_outcome(&state, &user, requested.as_deref(), outcome).await
}

/// `POST /api/assignments/clear?event=`.
pub async fn clear_all_assignments(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let outcome = assignments::clear_all(&state, &user, requested.as_deref(), &pairs).await;
    assignment_outcome(&state, &user, requested.as_deref(), outcome).await
}

/// `POST /api/assignments/auto?event=`.
pub async fn distribute_assignments(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let outcome = assignments::distribute(&state, &user, requested.as_deref(), &pairs).await;
    assignment_outcome(&state, &user, requested.as_deref(), outcome).await
}

/// `POST /api/devices/{id}/rename?event=`.
pub async fn rename_device(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let outcome = assignments::rename_device(&state, &user, requested.as_deref(), id, &pairs).await;
    assignment_outcome(&state, &user, requested.as_deref(), outcome).await
}

/// `POST /api/users/{id}/sign-out` (T1): sign a scout out everywhere.
pub async fn sign_out_everywhere(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
) -> Response {
    let outcome = assignments::sign_out_everywhere(&state, &user, requested.as_deref(), id).await;
    assignment_outcome(&state, &user, requested.as_deref(), outcome).await
}

/// `POST /api/frc/sync` (I13): refresh upstream data now.
///
/// One route, two callers. A script gets JSON counts. A browser posting the
/// lead-scout page's form gets that page back with the outcome on it: every
/// browser request is a plain navigation (U8), so a JSON body would be the
/// whole screen.
pub async fn manual_sync(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    headers: HeaderMap,
) -> Response {
    tracing::info!(user = %user.email, "manual sync requested");
    // On the FTC build, the FTC Events pull, as the schedule page's button
    // (F10). The route is not reached without one or the other.
    let outcome = if !state.upstream.enabled && state.upstream.ftc.is_some() {
        ManualSync::from(crate::ftc::pull(&state).await)
    } else {
        upstream::sync_now(&state.repo, &state.upstream).await
    };

    if wants_html(&headers) {
        lead_scout_page(
            &state,
            &user,
            requested.as_deref(),
            Some(&outcome),
            String::new(),
        )
        .await
    } else {
        axum::Json(outcome).into_response()
    }
}

async fn lead_scout_page(
    state: &AppState,
    user: &tt_core::user::User,
    requested: Option<&str>,
    outcome: Option<&ManualSync>,
    reviewed: String,
) -> Response {
    let (nav, context) = event_page(state, Some(user), requested).await;
    let mut panel = upstream::panel(&state.upstream, outcome, Utc::now());
    panel.last_bundle = crate::bundle::last_import(state).await;
    html(LeadScoutPage {
        title: "Lead Scout".into(),
        nav,
        season_name: state.season.name.clone(),
        upstream: panel,
        stored: events::stored(&*state.repo, &context).await,
        queue: review::queue(state, &context).await,
        refused: refused::list(state, &context).await,
        reviewed,
    })
}

// ── Team profile (U11) ──────────────────────────────────────────────────────

/// `GET /teams?team=`: everything known about a team at the selected event.
pub async fn team(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
    team: TeamParam,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(teams::page(&state, nav, &user, &context, &team).await)
}

// ── Notes (U22) ─────────────────────────────────────────────────────────────

/// `GET /notes`: the viewer's team's notes at the selected event, filtered.
pub async fn notes(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(
        tt_pages::notes::page(
            &*state.repo,
            &state.season,
            nav,
            user.team_number,
            &context,
            &query,
            Utc::now(),
        )
        .await,
    )
}

// ── Graph (U21) ─────────────────────────────────────────────────────────────

/// `GET /graph`: chosen teams' matches, one line per metric. The query is a
/// list, not a map: `team` and `metric` repeat.
pub async fn graph(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(
        tt_pages::graph::page(
            &*state.repo,
            &state.season,
            nav,
            &context,
            &query,
            Utc::now(),
        )
        .await,
    )
}

// ── Compare (DR1) ───────────────────────────────────────────────────────────

/// `GET /compare`: chosen teams side by side. The query is a list, not a
/// map: `team` repeats.
pub async fn compare(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(
        tt_pages::compare::page(
            &*state.repo,
            &state.season,
            nav,
            user.team_number,
            &context,
            &query,
            Utc::now(),
        )
        .await,
    )
}

// ── Pick list (U20) ─────────────────────────────────────────────────────────

/// `GET /pick-list`: the viewer's team's list for the selected event.
pub async fn pick_list(
    State(state): State<AppState>,
    Strategist(user): Strategist,
    EventParam(requested): EventParam,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    let removed = query.get("removed").and_then(|n| n.parse().ok());
    html(
        picklist::page(
            &state,
            nav,
            &user,
            &context,
            Vec::new(),
            String::new(),
            removed,
        )
        .await,
    )
}

/// `POST /api/pick-list?event=`: one change.
pub async fn change_pick_list(
    State(state): State<AppState>,
    Strategist(user): Strategist,
    EventParam(requested): EventParam,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    match picklist::change(&state, &user, requested.as_deref(), &context, &form).await {
        Ok(next) => Redirect::to(&next).into_response(),
        Err(error) => {
            // Only an add has typing worth keeping.
            let typed = form
                .iter()
                .any(|(n, v)| n == "op" && v == "add")
                .then(|| form.iter().find(|(n, _)| n == "team"))
                .flatten()
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            html(picklist::page(&state, nav, &user, &context, vec![error], typed, None).await)
        }
    }
}

/// `GET /api/pick-list/doc?event=`: the team's list as a document (L14).
pub async fn pick_list_doc(
    State(state): State<AppState>,
    Strategist(user): Strategist,
    EventParam(requested): EventParam,
) -> Response {
    let (_, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    pick_list_copy(picklist::exchange(&state, &user, requested.as_deref(), &context, None).await)
}

/// `POST /api/pick-list/doc?event=` with an update to it as the body: merged
/// into the team's list, and the whole list sent back.
pub async fn merge_pick_list(
    State(state): State<AppState>,
    Strategist(user): Strategist,
    EventParam(requested): EventParam,
    body: Bytes,
) -> Response {
    let (_, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    let update = (!body.is_empty()).then_some(&body[..]);
    pick_list_copy(picklist::exchange(&state, &user, requested.as_deref(), &context, update).await)
}

fn pick_list_copy(exchanged: Result<Vec<u8>, picklist::Refused>) -> Response {
    use picklist::Refused;
    match exchanged {
        Ok(state) => ([(CONTENT_TYPE, "application/octet-stream")], state).into_response(),
        Err(Refused::NoTeam) => (
            StatusCode::FORBIDDEN,
            "Your account has no team, and a pick list belongs to a team.",
        )
            .into_response(),
        Err(Refused::NoEvent) => (StatusCode::NOT_FOUND, "No such event.").into_response(),
        Err(Refused::NotAnUpdate) => (
            StatusCode::BAD_REQUEST,
            "The body is not a pick list update.",
        )
            .into_response(),
        Err(Refused::Storage) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "The server's storage did not answer.",
        )
            .into_response(),
    }
}

// ── Rankings (L11) and point values (L12) ───────────────────────────────────

/// `GET /lead-scout/rankings?sort=`.
pub async fn rankings(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    params: RankingParams,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(ranking::page(&state, nav, &context, &params).await)
}

/// `GET /lead-scout/rankings/enter`: type the rankings in (I14).
pub async fn rankings_entry(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    let saved = query.get("saved").and_then(|n| n.parse().ok());
    html(standings::page(&state, nav, &context, None, Vec::new(), saved).await)
}

/// `POST /api/rankings/manual?event=`: all of it, or nothing.
pub async fn save_rankings(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let text = pairs
        .iter()
        .find(|(name, _)| name == "standings")
        .map(|(_, value)| value.as_str())
        .unwrap_or_default();
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    match standings::save(&state, &user, requested.as_deref(), &context, text).await {
        Ok(next) => Redirect::to(&next).into_response(),
        Err(errors) => {
            html(standings::page(&state, nav, &context, Some(text.to_string()), errors, None).await)
        }
    }
}

/// `GET /lead-scout/schedule` (F3): seed the event's teams and matches.
pub async fn schedule_page(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(schedule::page(&state, nav, &context, None, Vec::new(), None).await)
}

/// `POST /api/schedule/import`: all of it, or nothing. The page comes back
/// either way: with the import's report, for the event it imported, or with
/// every bad row and the text as typed.
pub async fn import_schedule(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let posted = schedule::Posted::from_pairs(&pairs);
    match schedule::import(&state, &user, &posted).await {
        Ok(imported) => {
            let (nav, context) = event_page(&state, Some(&user), Some(&imported.event_key)).await;
            html(schedule::page(&state, nav, &context, None, Vec::new(), Some(imported)).await)
        }
        Err(errors) => {
            let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
            html(schedule::page(&state, nav, &context, Some(posted), errors, None).await)
        }
    }
}

/// `POST /api/ftc/pull` (F7): pull from the FTC Events API now. The schedule
/// page comes back with what the pull did, or why it could not.
pub async fn pull_ftc(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
) -> Response {
    let outcome = crate::ftc::pull(&state).await;
    tracing::info!(user = %user.email, "FTC pull asked for");
    let event = outcome.event_key.clone().or(requested);
    let (nav, context) = event_page(&state, Some(&user), event.as_deref()).await;
    let imported = outcome
        .event_key
        .clone()
        .map(|event_key| schedule::Imported {
            event_key,
            report: outcome.report.clone(),
            surrogates: outcome.surrogates.clone(),
        });
    let mut errors = outcome.errors;
    if imported.is_none() {
        // Got as far as FTC Events but stored nothing: say why.
        errors.extend(outcome.report);
    }
    html(schedule::page(&state, nav, &context, None, errors, imported).await)
}

/// `GET /lead-scout/weights`.
pub async fn weights(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    params: RankingParams,
) -> Response {
    let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
    let notice = match params.saved.as_deref() {
        Some("reset") => "Every point value is back to the season's default.",
        Some(_) => "Saved. Rankings use the new values now.",
        None => "",
    };
    html(ranking::weights_page(&state, nav, notice.into(), None).await)
}

fn weights_saved(requested: Option<&str>, what: &str) -> Response {
    let event = requested
        .map(|key| format!("event={key}&"))
        .unwrap_or_default();
    Redirect::to(&format!("/lead-scout/weights?{event}saved={what}")).into_response()
}

/// `POST /api/weights`: the whole form, or nothing.
pub async fn save_weights(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    match ranking::save_weights(&state, &user, &pairs).await {
        Ok(()) => weights_saved(requested.as_deref(), "1"),
        Err(refused) => {
            let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
            let (errors, storage) = match refused {
                ranking::WeightsRefused::Invalid(errors) => (errors, false),
                ranking::WeightsRefused::Storage => (Default::default(), true),
            };
            let mut page =
                ranking::weights_page(&state, nav, String::new(), Some((&pairs, errors))).await;
            if storage {
                page.errors
                    .push("Not saved: the server's storage did not answer. Try again.".into());
            }
            html(page)
        }
    }
}

/// `POST /api/weights/reset`.
pub async fn reset_weights(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
) -> Response {
    if ranking::reset_weights(&state, &user).await {
        weights_saved(requested.as_deref(), "reset")
    } else {
        let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
        let mut page = ranking::weights_page(&state, nav, String::new(), None).await;
        page.errors
            .push("Not reset: the server's storage did not answer. Try again.".into());
        html(page)
    }
}

// ── Review (L8-L10) ─────────────────────────────────────────────────────────

/// `GET /lead-scout/submissions/{id}`: one observation in full.
pub async fn review_page(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    reviewed: ReviewedParam,
    Path(id): Path<i64>,
) -> Response {
    let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
    // A verdict led here by "and see the next"; an undo, back to this one.
    let notice = match reviewed.0 {
        Some(tt_core::review::ReviewState::Pending) | None => reviewed.message(),
        Some(_) => format!("{} Here is the next one.", reviewed.message()),
    };
    match review::page(&state, nav, &user, id, notice, Vec::new(), String::new()).await {
        Some(page) => html(page),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `POST /api/observations/{id}/approve` and `.../decline`.
async fn verdict(
    state: AppState,
    user: tt_core::user::User,
    requested: Option<String>,
    id: i64,
    pairs: Vec<(String, String)>,
    decline: bool,
) -> Response {
    match review::decide(&state, &user, id, &pairs, decline).await {
        Ok(next) => Redirect::to(&next).into_response(),
        Err(review::Refused::Missing) => StatusCode::NOT_FOUND.into_response(),
        Err(review::Refused::Again { errors, reason }) => {
            let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
            match review::page(&state, nav, &user, id, String::new(), errors, reason).await {
                Some(page) => html(page),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }
}

/// `POST /api/observations/{id}/reopen`: undo a verdict (G3).
pub async fn reopen_observation(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
) -> Response {
    match review::reopen(&state, &user, id).await {
        Ok(next) => Redirect::to(&next).into_response(),
        Err(review::Refused::Missing) => StatusCode::NOT_FOUND.into_response(),
        Err(review::Refused::Again { errors, reason }) => {
            let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
            match review::page(&state, nav, &user, id, String::new(), errors, reason).await {
                Some(page) => html(page),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }
}

pub async fn approve_observation(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    verdict(state, user, requested, id, pairs, false).await
}

pub async fn decline_observation(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    verdict(state, user, requested, id, pairs, true).await
}

// ── Refused outbox entries (C10) ────────────────────────────────────────────

/// `GET /lead-scout/refused/{id}`: one entry the Pi refused, in full.
pub async fn refused_page(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    match refused::page(&state, nav, &context, &user, id, None, Vec::new()).await {
        Some(page) => html(page),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// A 303 onwards, or the refused entry again with why not.
async fn refused_outcome(
    state: &AppState,
    user: &tt_core::user::User,
    requested: Option<&str>,
    id: i64,
    outcome: Result<String, refused::Refused>,
) -> Response {
    match outcome {
        Ok(next) => Redirect::to(&next).into_response(),
        Err(refused::Refused::Missing) => StatusCode::NOT_FOUND.into_response(),
        Err(refused::Refused::Again { errors, draft }) => {
            let (nav, context) = event_page(state, Some(user), requested).await;
            match refused::page(state, nav, &context, user, id, draft.map(|d| *d), errors).await {
                Some(page) => html(page),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }
}

/// `POST /api/refused/{id}/record`: record it against the posted match and
/// team.
pub async fn record_refused(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let outcome = refused::record(&state, &user, id, &pairs).await;
    refused_outcome(&state, &user, requested.as_deref(), id, outcome).await
}

/// `POST /api/refused/{id}/dismiss`.
pub async fn dismiss_refused(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
) -> Response {
    let outcome = refused::dismiss(&state, &user, id, requested.as_deref()).await;
    refused_outcome(&state, &user, requested.as_deref(), id, outcome).await
}

// ── QR handoff (S13) ────────────────────────────────────────────────────────

/// `GET /lead-scout/scan`: the scanner for a tablet's forms.
pub async fn scan_page(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
) -> Response {
    let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(handoff::page(nav, None, Vec::new()))
}

/// `POST /api/handoff`: the frames read, one per line. The answer is a
/// page, not a redirect: its receipt code is made for this scan and kept
/// nowhere. Posting it again records nothing twice.
pub async fn receive_handoff(
    State(state): State<AppState>,
    LeadScout(user): LeadScout,
    EventParam(requested): EventParam,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let field = |wanted: &str| {
        pairs
            .iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, value)| value.as_str())
    };
    let query = requested
        .as_deref()
        .map(|key| format!("?event={key}"))
        .unwrap_or_default();
    // A scout's saved file (C15), or the codes off their screen (S13).
    let outcome = match field("file") {
        Some(file) => handoff::receive_file(&state, &user, file, &query).await,
        None => handoff::receive(&state, &user, field("frames").unwrap_or_default(), &query).await,
    };
    let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
    match outcome {
        Ok(result) => html(handoff::page(nav, Some(result), Vec::new())),
        Err(errors) => html(handoff::page(nav, None, errors)),
    }
}

/// Whether the caller is a browser expecting a page, rather than a script
/// expecting data. Browsers put `text/html` in `Accept` on every navigation and
/// form post; `fetch` and `curl` send `*/*`.
pub(crate) fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"))
}

// ── Scouting (U4) ───────────────────────────────────────────────────────────

/// `GET /submission/download`: the scouting page as one file, for this
/// scout on this tablet, to open with no server (C15).
pub async fn download_scout_file(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
    headers: HeaderMap,
    uri: axum::http::Uri,
    tls: Option<axum::Extension<crate::tls::OverTls>>,
) -> Response {
    let (_, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    let reached = crate::scout_file::Reached {
        uri: &uri,
        headers: &headers,
        tls: tls.is_some(),
    };
    crate::scout_file::download(&state, &user, &context, &reached).await
}

pub async fn submission(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
    ScoutQuery(params): ScoutQuery,
    headers: HeaderMap,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    let device = scouting::device_id(&state, device_uuid(&headers).as_deref()).await;
    html(
        scouting::page(
            &state,
            &user,
            device,
            nav,
            &context,
            &params,
            None,
            Vec::new(),
        )
        .await,
    )
}

/// `POST /api/submission`: save an observation, then show the next step.
///
/// Post/redirect/get on success, so a reload of the confirmation cannot post
/// again. A failed save re-renders the page with the answers kept.
pub async fn submit_observation(
    State(state): State<AppState>,
    Auth(user): Auth,
    EventParam(requested): EventParam,
    headers: HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let device = device_uuid(&headers);
    match scouting::submit(&state, &user, device.as_deref(), &pairs).await {
        Ok(next) => Redirect::to(&next).into_response(),
        Err(rejected) => {
            let rejected = *rejected;
            let event = rejected.event_key.as_deref().or(requested.as_deref());
            let (nav, context) = event_page(&state, Some(&user), event).await;
            let device = scouting::device_id(&state, device.as_deref()).await;
            html(
                scouting::page(
                    &state,
                    &user,
                    device,
                    nav,
                    &context,
                    &rejected.params,
                    rejected.draft,
                    rejected.errors,
                )
                .await,
            )
        }
    }
}

// ── Drive coach (U18) ───────────────────────────────────────────────────────

/// `GET /drive-coach`: the coach's team's matches, from the local schedule.
pub async fn drive_coach(
    State(state): State<AppState>,
    Coach(user): Coach,
    EventParam(requested): EventParam,
) -> Response {
    let (nav, context) = event_page(&state, Some(&user), requested.as_deref()).await;
    html(tt_pages::coach::page(&*state.repo, nav, user.team_number, &context, Utc::now()).await)
}

// ── Admin database viewer (U17) ─────────────────────────────────────────────

/// `GET /admin/db?table=&page=`: a read-only browse of the tables an admin may
/// see. The retired viewer had no guard at all (REBUILD_SPEC.md 12.4); this
/// one is unreachable without the `Admin` extractor below.
pub async fn admin_db(
    State(state): State<AppState>,
    Admin(user): Admin,
    EventParam(requested): EventParam,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
    let table = query.get("table").map(String::as_str);
    let page = query.get("page").and_then(|p| p.parse().ok());
    html(admin::page(&state, nav, table, page).await)
}

// ── Account administration (G1) ─────────────────────────────────────────────

/// `?event=` to carry back to the page, only if it could be an event key:
/// it lands in a redirect, so nothing else of the request's goes with it.
fn event_query(requested: Option<&str>) -> String {
    requested
        .filter(|key| key.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(|key| format!("?event={key}"))
        .unwrap_or_default()
}

/// `GET /admin/users?done=&id=`: every account, to change its roles and team
/// number or reset its password.
pub async fn admin_users(
    State(state): State<AppState>,
    Admin(user): Admin,
    EventParam(requested): EventParam,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (nav, _) = event_page(&state, Some(&user), requested.as_deref()).await;
    let done = query
        .get("done")
        .and_then(|code| accounts::Done::parse(code))
        .zip(query.get("id").and_then(|id| id.parse().ok()));
    html(accounts::page(&state, &user, nav, done).await)
}

/// `POST /api/admin/users/{id}`: set an account's roles and team number.
pub async fn save_account(
    State(state): State<AppState>,
    Admin(user): Admin,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let back = event_query(requested.as_deref());
    Redirect::to(&accounts::save(&state, &user, &back, id, &pairs).await).into_response()
}

/// `POST /api/admin/users/{id}/password`: reset a forgotten password, which
/// signs that account out everywhere.
pub async fn reset_account_password(
    State(state): State<AppState>,
    Admin(user): Admin,
    EventParam(requested): EventParam,
    Path(id): Path<i64>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let back = event_query(requested.as_deref());
    Redirect::to(&accounts::reset_password(&state, &user, &back, id, &pairs).await).into_response()
}

//! Askama templates and their view models.
//!
//! Askama compiles templates to Rust at build time, so a malformed template is a
//! build error rather than a runtime 500 -- worth a great deal on a team of
//! high-school students (REBUILD_SPEC.md 7).
//!
//! This crate has no server dependencies: a page is a struct and a template,
//! and can be rendered and tested without a database or a web server.
//!
//! View models live beside their templates: handlers assemble a struct, the
//! template consumes it, and no template ever reaches back into storage.

use askama::Template;

mod admin;
pub use admin::{
    AccountRow, AdminCell, AdminPage, AdminRow, AdminTable, AdminTableView, AdminUsersPage,
};
mod assignments;
pub use assignments::{
    AssigneeChoice, AssignmentGrid, AssignmentsPage, DeviceRow, EditorOption, EditorSlot, GridCell,
    GridRow, MatchEditor, PoolEntry, RotationRow, TallyRow, assignments_href,
};
mod coach;
pub use coach::{AllianceView, CoachCard, CoachTeam, DriveCoachPage};
mod compare;
pub use compare::{
    AddOption, BoxPlot, Choice, CompareCell, CompareColumn, CompareGroup, ComparePage, CompareRow,
};
mod graph;
pub use graph::{Chip, GraphPage, TableRow, TeamTable};
mod notes;
pub use notes::{FilterOption, NoteEntry, NotesPage};
mod picklist;
pub use picklist::{Candidate, PickListPage, PickRow, TagOption};
mod scouting;
pub use scouting::{
    AllianceSlots, AssignedCard, Draft, DutyRow, FormField, FormInput, FormOption, FormSection,
    Keypad, MatchLink, MatchOption, MatchPicker, RobotSlot, ScoutForm, SubmissionPage, choose_href,
    draft_key, form_sections, scout_href,
};
mod team;
pub use team::{
    EventLink, NoteLine, StatLine, SummaryLine, SummarySection, TeamAtEvent, TeamCard,
    TeamMatchLine, TeamPage, stat_lines, summary_sections, team_href,
};
use tt_model::link::Link;
use tt_model::records::{Event, MatchRecord, Team};
use tt_model::user::User;

/// A template failed to render.
///
/// Wraps the engine's error so callers never name it. `tt-web` depends on this
/// crate, not on Askama -- swapping engines is then a change here and nowhere
/// else.
#[derive(Debug, thiserror::Error)]
#[error("template render failed: {0}")]
pub struct RenderError(#[from] askama::Error);

/// Renders to a complete HTML string.
///
/// Blanket-implemented for every Askama template in this crate, so adding a page
/// costs one `#[derive(Template)]` and nothing else.
pub trait Page {
    fn render_html(&self) -> Result<String, RenderError>;
}

impl<T: Template> Page for T {
    fn render_html(&self) -> Result<String, RenderError> {
        Ok(self.render()?)
    }
}

/// Layout chrome: what the nav bar and footer need on every page.
///
/// Assembled once per request from the signed-in user. Role flags are
/// pre-resolved here so templates never contain access logic -- and note that
/// hiding a nav link is a courtesy, not a permission check. The typed guard on
/// the handler is the actual control.
#[derive(Debug, Clone, Default)]
pub struct Nav {
    pub signed_in: bool,
    /// 0 when signed out. For `static/js/outbox.js` and `saved.js`, to tell
    /// whose held forms and whose saved pages the device has.
    pub user_id: i64,
    pub name: String,
    pub can_lead: bool,
    pub can_coach: bool,
    /// May open the pick list: a lead scout or a coach.
    pub can_pick: bool,
    pub can_admin: bool,
    /// False when the database is unreachable, so the footer can say so rather
    /// than letting a scout type into a form that will not save.
    pub storage_ready: bool,
    /// The header's event switcher. Hidden on pages that set no options.
    pub event: EventSwitcher,
    /// The connection chip in the header.
    pub link: LinkChips,
    /// The offline shell, which cannot know who is looking: no account
    /// links at all, rather than a "Sign in" to someone who is signed in.
    pub offline_shell: bool,
    /// What this page was built by, for `static/js/link.js` to compare
    /// with `/health`. Empty build: not stamped, nothing compared.
    pub version: PageVersion,
}

/// The versions a page was rendered under.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageVersion {
    /// `BUILD_VERSION`: the binary's static files, templates, and worker.
    pub build: String,
    /// The newest migration: the database schema.
    pub schema: i64,
    /// The season's form version: what the scouting form asks.
    pub form: i64,
}

impl Nav {
    pub fn anonymous(storage_ready: bool) -> Self {
        Self {
            storage_ready,
            ..Self::default()
        }
    }

    pub fn for_user(user: Option<&User>, storage_ready: bool) -> Self {
        match user {
            Some(u) => Self {
                signed_in: true,
                user_id: u.id,
                name: u.name.clone(),
                can_lead: u.roles.can_lead(),
                can_coach: u.roles.can_coach(),
                can_pick: u.roles.can_pick(),
                can_admin: u.roles.can_admin(),
                storage_ready,
                event: EventSwitcher::default(),
                link: LinkChips::default(),
                offline_shell: false,
                version: PageVersion::default(),
            },
            None => Self::anonymous(storage_ready),
        }
    }
}

/// The connection chip: this device's link to the server.
///
/// Every state `static/js/link.js` may switch to is rendered, one shown and the
/// rest hidden, so the words stay in `tt_model::link` and the script only picks
/// one. Without the script the chip says Synced, which is true of a page that
/// just came from the server.
#[derive(Debug, Clone)]
pub struct LinkChips {
    pub states: Vec<LinkChip>,
}

#[derive(Debug, Clone)]
pub struct LinkChip {
    pub key: &'static str,
    pub label: String,
    pub meaning: String,
    pub class: &'static str,
    pub shown: bool,
    /// The label and meaning have `tt_model::link::COUNT` where the script
    /// puts a number (held entries).
    pub counted: bool,
}

impl Default for LinkChips {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkChips {
    /// What the page's outbox holds is the device's to count, so the
    /// held state is rendered with a blank for `link.js` to fill.
    pub fn new() -> Self {
        let shown = Link::classify(true, false, 0);
        let mut states: Vec<LinkChip> = [Link::Synced, Link::Syncing, Link::Offline { unsent: 0 }]
            .into_iter()
            .map(|link| LinkChip {
                key: link.key(),
                label: link.label(),
                meaning: link.meaning(),
                class: link.css_class(),
                shown: link == shown,
                counted: false,
            })
            .collect();
        let (label, meaning) = Link::held_template();
        states.push(LinkChip {
            key: "held",
            label,
            meaning,
            class: Link::Offline { unsent: 1 }.css_class(),
            shown: false,
            counted: true,
        });
        LinkChips { states }
    }
}

/// The event switcher in the header.
///
/// The selected event lives in the URL (`?event=2026mabil`), not on the
/// session: a page is bookmarkable, two tabs can show two events, and nothing
/// about it needs the server's memory -- which is what it will need offline.
#[derive(Debug, Clone, Default)]
pub struct EventSwitcher {
    pub options: Vec<EventOption>,
    /// Key of the event the page is showing; empty when there is none.
    pub selected: String,
}

#[derive(Debug, Clone)]
pub struct EventOption {
    pub key: String,
    /// `"Greater Boston Regional · Mar 12–15"`.
    pub label: String,
    /// Precomputed so the template holds no comparison logic.
    pub selected: bool,
}

impl EventSwitcher {
    pub fn new(events: &[Event], selected: Option<&Event>) -> Self {
        let selected = selected.map(|e| e.key.clone()).unwrap_or_default();
        Self {
            options: events
                .iter()
                .map(|e| EventOption {
                    key: e.key.clone(),
                    label: match e.date_range() {
                        Some(dates) => format!("{} · {dates}", e.name),
                        None => e.name.clone(),
                    },
                    selected: e.key == selected,
                })
                .collect(),
            selected,
        }
    }

    /// `?event=<key>` for event-scoped links, so moving between pages keeps the
    /// event. Empty when nothing is selected.
    ///
    /// Not percent-encoded: keys are `{year}{event code}`, alphanumeric, and
    /// only ever taken from the database, never echoed from a request.
    pub fn query(&self) -> String {
        if self.selected.is_empty() {
            String::new()
        } else {
            format!("?event={}", self.selected)
        }
    }
}

/// What the home page says about the selected event.
#[derive(Debug, Clone, Default)]
pub struct EventPanel {
    pub summary: Option<EventSummary>,
    /// The URL named an event this database does not have.
    pub unknown_key: String,
    /// The database holds no events at all.
    pub none_loaded: bool,
}

#[derive(Debug, Clone)]
pub struct EventSummary {
    pub name: String,
    /// `"Mar 12–15, 2026"`; empty when the event has no dates.
    pub dates: String,
    pub location: String,
    pub team_count: usize,
    pub match_count: usize,
    pub played_count: usize,
    /// By team number.
    pub roster: Vec<RosterEntry>,
    /// The viewer has a team and it is not on the roster (REBUILD_SPEC.md 5.1).
    pub team_missing: bool,
}

#[derive(Debug, Clone)]
pub struct RosterEntry {
    pub number: i32,
    pub name: String,
    /// The viewer's own team, so they can find it in a list of fifty.
    pub is_viewer: bool,
}

impl EventSummary {
    pub fn new(
        event: &Event,
        roster: &[Team],
        matches: &[MatchRecord],
        viewer_team: Option<i32>,
    ) -> Self {
        Self {
            name: event.name.clone(),
            dates: event.date_range_with_year().unwrap_or_default(),
            location: event.location.clone().unwrap_or_default(),
            team_count: roster.len(),
            match_count: matches.len(),
            played_count: matches.iter().filter(|m| m.played).count(),
            roster: roster
                .iter()
                .map(|t| RosterEntry {
                    number: t.number,
                    name: t.name.clone(),
                    is_viewer: viewer_team == Some(t.number),
                })
                .collect(),
            team_missing: viewer_team.is_some_and(|n| !roster.iter().any(|t| t.number == n)),
        }
    }
}

/// Status page shown when there is nothing else to say yet -- including when the
/// database is down and the app is deliberately serving degraded pages.
#[derive(Template)]
#[template(path = "health.html")]
pub struct HealthPage {
    pub storage_ready: bool,
    pub schema_version: Option<i64>,
}

#[derive(Template)]
#[template(path = "pages/home.html")]
pub struct HomePage {
    pub title: String,
    pub nav: Nav,
    pub team_display: String,
    pub season_name: String,
    pub season_year: i32,
    pub event: EventPanel,
}

#[derive(Template)]
#[template(path = "pages/sign_in.html")]
pub struct SignInPage {
    pub title: String,
    pub nav: Nav,
    /// Preserved across a failed attempt so the user does not retype it.
    pub email: String,
    pub error: String,
}

#[derive(Template)]
#[template(path = "pages/sign_up.html")]
pub struct SignUpPage {
    pub title: String,
    pub nav: Nav,
    pub name: String,
    pub email: String,
    pub team_number: String,
    pub error: String,
    /// The first account on a fresh database becomes an admin; say so, so it is
    /// a deliberate act rather than a surprise.
    pub first_account: bool,
}

/// `GET /help`: how to scout, and what the chip and the notices mean.
/// Public, so a scout who cannot sign in can still read it.
#[derive(Template)]
#[template(path = "pages/help.html")]
pub struct HelpPage {
    pub title: String,
    pub nav: Nav,
}

/// The offline shell: what the service worker shows when a page cannot
/// be fetched. Cached once per build for every device, so it is built from
/// nothing about the viewer: an anonymous nav, and storage taken as working.
#[derive(Template)]
#[template(path = "pages/offline.html")]
pub struct OfflinePage {
    pub title: String,
    pub nav: Nav,
}

impl Default for OfflinePage {
    fn default() -> Self {
        OfflinePage {
            title: "Offline".into(),
            nav: Nav {
                offline_shell: true,
                ..Nav::anonymous(true)
            },
        }
    }
}

/// Which dead end a browser reached. Picks the wording on the error page;
/// the status code itself stays whatever the server said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// 404: nothing at this address.
    NotFound,
    /// 405: the address a form posts to, opened as a page. After a form comes
    /// back with an error the address bar shows it, so opening it again -- from
    /// history, the address bar, or a restored tab -- lands here.
    FormAddress,
    /// Any other 4xx: the server could not use what was sent.
    Refused,
    /// 5xx.
    ServerFault,
}

impl ErrorKind {
    pub fn for_status(status: u16) -> Self {
        match status {
            404 => Self::NotFound,
            405 => Self::FormAddress,
            500.. => Self::ServerFault,
            _ => Self::Refused,
        }
    }

    /// The page heading, and its tab title.
    pub fn heading(self) -> &'static str {
        match self {
            Self::NotFound => "Page not found",
            Self::FormAddress => "Nothing to show here",
            Self::Refused => "That did not work",
            Self::ServerFault => "Something went wrong",
        }
    }
}

/// What a browser gets instead of an empty or plain-text error response
/// (`tt-web`'s `errors` layer). Full layout, so the nav is there to go on from.
#[derive(Template)]
#[template(path = "pages/error.html")]
pub struct ErrorPage {
    pub title: String,
    pub nav: Nav,
    pub kind: ErrorKind,
    pub status: u16,
    /// The address asked for, shown so a scout can read it out to whoever is
    /// fixing the link.
    pub path: String,
}

impl ErrorPage {
    pub fn new(status: u16, path: String, nav: Nav) -> Self {
        let kind = ErrorKind::for_status(status);
        Self {
            title: kind.heading().into(),
            nav,
            kind,
            status,
            path,
        }
    }
}

/// The lead-scout panel: the review queue, links to the lead scout's pages,
/// the upstream card and the manual sync.
#[derive(Template)]
#[template(path = "pages/lead_scout.html")]
pub struct LeadScoutPage {
    pub title: String,
    pub nav: Nav,
    pub season_name: String,
    pub upstream: UpstreamPanel,
    /// What is stored for the selected event, so a sync can be watched landing.
    /// `None` with no event, or when storage could not say.
    pub stored: Option<StoredCounts>,
    /// The review queue. `None` with no event selected.
    pub queue: Option<ReviewQueue>,
    /// What the review that led here did.
    pub reviewed: String,
}

// ── Rankings and weights ────────────────────────────────────────

/// Teams at an event, by official rank or by what scouts recorded.
#[derive(Template)]
#[template(path = "pages/rankings.html")]
pub struct RankingsPage {
    pub title: String,
    pub nav: Nav,
    pub event_name: String,
    /// Why there is no table, when there is not.
    pub unavailable: String,
    pub errors: Vec<String>,
    pub rows: Vec<RankingView>,
    /// The column headers, each a link that sorts by it.
    pub columns: Vec<SortLink>,
    /// Observations still waiting for review: not counted yet.
    pub pending: usize,
    /// Point values the lead scout has changed from the schema.
    pub weights_changed: usize,
    /// When the newest counted observation was recorded; empty with none.
    pub latest_scouted: String,
    /// When the ranks were last synced or typed in; empty when there are none.
    pub ranks_updated: String,
    /// Old enough, while the event runs, that the ranks may have moved.
    pub ranks_stale: bool,
}

#[derive(Debug, Clone)]
pub struct SortLink {
    pub label: &'static str,
    pub href: String,
    /// This column orders the table.
    pub current: bool,
    /// Right-aligned numbers.
    pub numeric: bool,
}

#[derive(Debug, Clone)]
pub struct RankingView {
    /// Empty when the event has not ranked the team.
    pub rank: String,
    pub team: i32,
    pub name: String,
    /// `"12.5"`; empty when no approved observation counts.
    pub score: String,
    /// How many observations the score averages.
    pub n: usize,
    /// Too few observations to lean on.
    pub thin: bool,
}

/// Fewer observations than this and a score is marked as thin.
pub const THIN_BELOW: usize = 3;

/// Typing the rankings in off the audience display.
#[derive(Template)]
#[template(path = "pages/rankings_entry.html")]
pub struct RankingsEntryPage {
    pub title: String,
    pub nav: Nav,
    pub event_name: String,
    /// Why there is no form, when there is not.
    pub unavailable: String,
    /// Every bad line of a refused save, or anything else that stopped it.
    pub errors: Vec<String>,
    /// This is a save coming back refused, so nothing was stored.
    pub refused: bool,
    /// What the save that led here did.
    pub notice: String,
    /// The box's contents: the stored ranking, or what a refused save sent.
    pub text: String,
    /// How old the stored ranking is, `"12 min ago"`; empty when there is none.
    pub as_of: String,
    pub roster_size: usize,
    pub post_href: String,
    pub back_href: String,
}

/// The point values behind the scouting score.
#[derive(Template)]
#[template(path = "pages/weights.html")]
pub struct WeightsPage {
    pub title: String,
    pub nav: Nav,
    pub groups: Vec<WeightGroup>,
    /// What the save that led here did.
    pub notice: String,
    /// The form came back with values to fix: nothing was saved.
    pub rejected: bool,
    /// Anything else that stopped a save.
    pub errors: Vec<String>,
    /// Point values currently changed from the schema.
    pub changed: usize,
}

#[derive(Debug, Clone)]
pub struct WeightGroup {
    pub field_label: String,
    pub inputs: Vec<WeightInput>,
}

#[derive(Debug, Clone)]
pub struct WeightInput {
    /// `weight_{field}__{option}`.
    pub name: String,
    pub option_label: String,
    /// As stored, or as typed when the form came back.
    pub value: String,
    pub default: i64,
    /// Differs from the default.
    pub changed: bool,
    pub error: String,
}

// ── Review ─────────────────────────────────────────────────────────

/// Observations waiting for the lead scout, oldest first.
#[derive(Debug, Clone, Default)]
pub struct ReviewQueue {
    pub items: Vec<QueueItem>,
    /// Storage could not say. Distinct from an empty queue, which is good news.
    pub unavailable: bool,
    /// This page, which the queue refreshes itself from.
    pub live_href: String,
}

#[derive(Debug, Clone)]
pub struct QueueItem {
    pub id: i64,
    /// `"Q14 · 254 · Red"`.
    pub heading: String,
    pub scout: String,
    /// `"5 minutes ago"`.
    pub ago: String,
    /// Every free-text field blank: the retired queue's yellow flag.
    pub missing_notes: bool,
    /// The detail page.
    pub href: String,
}

/// One observation in full, for the lead scout to approve or decline.
#[derive(Template)]
#[template(path = "pages/review.html")]
pub struct ReviewPage {
    pub title: String,
    pub nav: Nav,
    pub id: i64,
    /// `"Q14 · Team 254 · Red"`.
    pub heading: String,
    pub team_name: String,
    /// `"Sam, 5 minutes ago"`.
    pub byline: String,
    pub state: &'static str,
    pub state_label: &'static str,
    /// `"Declined by Kim, 2 minutes ago: that was 1678"`, or `"Put back to
    /// waiting by Kim, ..."` after an undo. Empty while never reviewed.
    pub verdict: String,
    pub answers: Vec<tt_model::review::AnswerGroup>,
    /// Said in place of notes held back from this viewer: whose they
    /// are, e.g. "Only scouts on team 10101 can read these notes."
    pub hidden_notes: String,
    pub missing_notes: bool,
    /// Saved on a different version of the form than the one in use.
    pub other_version: String,
    pub pending: bool,
    /// The verdict on the previous observation, when "and see the next" led
    /// here, or that this one was just put back to waiting.
    pub notice: String,
    pub errors: Vec<String>,
    /// A decline reason coming back after a refused decline.
    pub reason: String,
    /// Waiting after this one, for "Approve" to say where it goes next.
    pub waiting: usize,
    pub back_href: String,
}

/// The scouting form as a sheet of paper: `/paper`. Made from the season file,
/// so it always asks what the form asks. Printed before an event, for when a
/// Chromebook or the server is out of action.
#[derive(Template)]
#[template(path = "pages/paper.html")]
pub struct PaperPage {
    pub title: String,
    pub nav: Nav,
    pub season_name: String,
    pub form_version: i64,
    /// The season's form, blank.
    pub sections: Vec<FormSection>,
}

/// Everything the signed-in scout has recorded at the event, for them to read
/// back: `/submission/mine`. Read-only, so a device may keep a copy of it.
#[derive(Template)]
#[template(path = "pages/my_submissions.html")]
pub struct MySubmissionsPage {
    pub title: String,
    pub nav: Nav,
    /// Empty with no event selected.
    pub event_name: String,
    /// Storage could not say. Distinct from having recorded nothing.
    pub unavailable: bool,
    pub items: Vec<MySubmission>,
}

#[derive(Debug, Clone)]
pub struct MySubmission {
    /// `"Q14 · Team 254 · Red 2"`.
    pub heading: String,
    /// `"5 minutes ago"`.
    pub when: String,
    /// `"pending"`, `"approved"` or `"declined"`.
    pub state: &'static str,
    /// `"Waiting for review"`, and so on.
    pub state_label: &'static str,
    /// Why a lead declined it. Empty otherwise.
    pub reason: String,
    pub answers: Vec<tt_model::review::AnswerGroup>,
}

/// A scout's record that the lead scout declined, and how to answer it.
#[derive(Debug, Clone)]
pub struct DeclinedNotice {
    /// `"team 254 in Q2"`.
    pub what: String,
    pub reason: String,
    pub reviewer: String,
    /// Records the robot again.
    pub href: String,
}

/// How much of one event the server holds.
#[derive(Debug, Clone)]
pub struct StoredCounts {
    pub event_name: String,
    pub teams: usize,
    pub matches: usize,
    pub played: usize,
}

/// The "FIRST and TBA data" card: what the server knows about its upstream
/// feeds, and the button that refreshes them.
#[derive(Debug, Clone, Default)]
pub struct UpstreamPanel {
    /// The server's uplink, e.g. "No internet", and its badge class.
    pub uplink_label: &'static str,
    pub uplink_class: &'static str,
    /// "3 minutes ago", or "never".
    pub last_sync: String,
    /// Synced, but long enough ago that the data should not be trusted as live.
    pub stale: bool,
    pub first_configured: bool,
    pub tba_configured: bool,
    /// The outcome of a sync requested from this page. Empty on a plain visit.
    pub result_headline: String,
    pub result_ok: bool,
    pub result_problems: Vec<String>,
}

#[derive(Template)]
#[template(path = "pages/account.html")]
pub struct AccountPage {
    pub title: String,
    pub nav: Nav,
    pub user_name: String,
    pub user_email: String,
    pub team_display: String,
    pub role_labels: Vec<&'static str>,
    pub error: String,
    pub success: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tt_model::user::Roles;

    fn user(name: &str, roles: Roles) -> User {
        User {
            id: 1,
            email: "scout@example.com".into(),
            name: name.into(),
            team_number: Some(10101),
            roles,
        }
    }

    pub(crate) fn nav(roles: Roles) -> Nav {
        Nav::for_user(Some(&user("Sam", roles)), true)
    }

    #[test]
    fn renders_ready_state_with_schema_version() {
        let html = HealthPage {
            storage_ready: true,
            schema_version: Some(3),
        }
        .render_html()
        .expect("render");
        assert!(html.contains("ready"));
        assert!(html.contains("v3"));
    }

    #[test]
    fn renders_degraded_state_when_storage_is_down() {
        // The degraded path is the one that matters: this page has to render at
        // all when the database is unreachable.
        let html = HealthPage {
            storage_ready: false,
            schema_version: None,
        }
        .render_html()
        .expect("render");
        assert!(html.contains("unavailable"));
        assert!(html.contains("not yet migrated"));
    }

    #[test]
    fn nav_hides_privileged_links_from_a_plain_scout() {
        let html = HomePage {
            title: "Home".into(),
            nav: nav(Roles::SCOUT),
            team_display: "10101".into(),
            season_name: "Rebuilt".into(),
            season_year: 2026,
            event: EventPanel::default(),
        }
        .render_html()
        .expect("render");

        assert!(html.contains("/submission"));
        assert!(!html.contains("/lead-scout"));
        assert!(!html.contains("/drive-coach"));
        assert!(!html.contains("/admin/db"));
        assert!(!html.contains("/admin/users"));
    }

    #[test]
    fn nav_shows_lead_and_coach_links_to_an_admin() {
        let html = HomePage {
            title: "Home".into(),
            nav: nav(Roles {
                is_admin: true,
                ..Roles::SCOUT
            }),
            team_display: "10101".into(),
            season_name: "Rebuilt".into(),
            season_year: 2026,
            event: EventPanel::default(),
        }
        .render_html()
        .expect("render");

        assert!(html.contains("/lead-scout"));
        assert!(html.contains("/drive-coach"));
        assert!(html.contains("/admin/db"));
        assert!(html.contains("/admin/users"));
    }

    #[test]
    fn anonymous_visitors_see_sign_in_not_scouting() {
        let html = HomePage {
            title: "Home".into(),
            nav: Nav::anonymous(true),
            team_display: String::new(),
            season_name: "Rebuilt".into(),
            season_year: 2026,
            event: EventPanel::default(),
        }
        .render_html()
        .expect("render");

        assert!(html.contains("/sign-in"));
        assert!(html.contains("/sign-up"));
        assert!(!html.contains("/submission"));
    }

    #[test]
    fn a_degraded_footer_warns_that_nothing_is_being_saved() {
        let html = HomePage {
            title: "Home".into(),
            nav: Nav::anonymous(false),
            team_display: String::new(),
            season_name: "Rebuilt".into(),
            season_year: 2026,
            event: EventPanel::default(),
        }
        .render_html()
        .expect("render");
        assert!(html.contains("Storage unavailable"));
    }

    // ── Event switcher and summary ─────────────────────────────────

    fn event(key: &str, name: &str) -> Event {
        Event {
            key: key.into(),
            name: name.into(),
            location: Some("Boston, MA".into()),
            timezone: None,
            start_date: chrono_date(2026, 3, 12),
            end_date: chrono_date(2026, 3, 15),
            event_code: None,
            event_type: None,
            district_key: None,
            week: None,
        }
    }

    fn chrono_date(y: i32, m: u32, d: u32) -> Option<chrono::NaiveDate> {
        chrono::NaiveDate::from_ymd_opt(y, m, d)
    }

    pub(crate) fn team(number: i32, name: &str) -> Team {
        Team {
            number,
            name: name.into(),
            nickname: None,
            school: None,
            city: None,
            state: None,
            country: None,
            rookie_year: None,
            website: None,
        }
    }

    fn home(nav: Nav, event: EventPanel) -> String {
        HomePage {
            title: "Home".into(),
            nav,
            team_display: String::new(),
            season_name: "Rebuilt".into(),
            season_year: 2026,
            event,
        }
        .render_html()
        .expect("render")
    }

    #[test]
    fn the_switcher_marks_the_selected_event_and_carries_it_in_links() {
        let events = [
            event("2026mabil", "Boston"),
            event("2026nhgrs", "Granite State"),
        ];
        let switcher = EventSwitcher::new(&events, Some(&events[1]));

        assert_eq!(switcher.options[0].label, "Boston · Mar 12–15");
        assert!(!switcher.options[0].selected);
        assert!(switcher.options[1].selected);
        assert_eq!(switcher.query(), "?event=2026nhgrs");
        assert_eq!(EventSwitcher::new(&events, None).query(), "");

        let mut nav = nav(Roles {
            is_admin: true,
            ..Roles::SCOUT
        });
        nav.event = switcher;
        let html = home(nav, EventPanel::default());
        assert!(
            html.contains(r#"<option value="2026nhgrs" selected>"#),
            "{html}"
        );
        for link in [
            "/?event=2026nhgrs",
            "/submission?event=2026nhgrs",
            "/lead-scout?event=2026nhgrs",
        ] {
            assert!(html.contains(&format!(r#"href="{link}""#)), "{link}");
        }
    }

    #[test]
    fn the_sections_stay_inside_the_header_before_the_page() {
        // The wide-screen sidebar is pure CSS and relies on this order.
        let html = home(
            nav(Roles {
                is_admin: true,
                ..Roles::SCOUT
            }),
            EventPanel::default(),
        );
        assert!(html.contains(r#"<body class="has-tabs">"#));
        let marks = [
            r#"<header class="nav">"#,
            r#"id="link-chip""#,
            r#"<nav class="nav-links" aria-label="Main">"#,
            r#"class="team-jump""#,
            r#"class="nav-account""#,
            "</header>",
            r#"<main id="main" class="page">"#,
        ];
        let at: Vec<usize> = marks
            .iter()
            .map(|m| html.find(m).unwrap_or_else(|| panic!("missing {m}")))
            .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "order: {at:?}");
    }

    #[test]
    fn every_section_has_an_icon_and_keeps_its_name() {
        // Icons only hides the words with CSS, so every link must still hold
        // its name in the page, and the head script must run before paint.
        let html = home(
            nav(Roles {
                is_admin: true,
                ..Roles::SCOUT
            }),
            EventPanel::default(),
        );
        let start = html
            .find(r#"<nav class="nav-links" aria-label="Main">"#)
            .expect("the sections");
        let block = &html[start..];
        let block = &block[..block.find("</nav>").unwrap()];
        let links = block.matches("<a ").count();
        assert_eq!(links, 10, "an admin sees every section: {block}");
        assert_eq!(block.matches(r#"class="nav-icon""#).count(), links);
        assert_eq!(block.matches(r#"<span class="nav-label">"#).count(), links);
        assert_eq!(block.matches(r#"aria-hidden="true""#).count(), links);
        for name in ["Home", "Scout", "Teams", "Graph", "Notes", "Accounts"] {
            assert!(block.contains(&format!(r#"title="{name}""#)), "{name}");
            assert!(
                block.contains(&format!(r#"<span class="nav-label">{name}</span>"#)),
                "{name}"
            );
        }
        for needle in [
            "data-sidebar-toggle",
            r#"aria-pressed="false""#,
            r#"src="/static/js/sidebar.js""#,
        ] {
            assert!(html.contains(needle), "{needle}");
        }
        let at = html.find(r#"src="/static/js/sidebar.js""#).unwrap();
        let tag_start = html[..at].rfind("<script").unwrap();
        let tag = &html[tag_start..at + html[at..].find('>').unwrap()];
        assert!(!tag.contains("defer"), "{tag}");
        assert!(at < html.find("</head>").unwrap(), "in the head");
    }

    #[test]
    fn with_no_events_there_is_no_switcher() {
        let html = home(nav(Roles::SCOUT), EventPanel::default());
        assert!(
            !html.contains("event-switcher\""),
            "no empty select in the header"
        );
        assert!(
            html.contains(r#"href="/submission""#),
            "and links carry nothing"
        );
    }

    #[test]
    fn a_summary_counts_teams_and_matches_and_finds_the_viewer() {
        let roster = [team(254, "Cheesy Poofs"), team(10101, "Teal Team")];
        let summary = EventSummary::new(&event("2026mabil", "Boston"), &roster, &[], Some(10101));

        assert_eq!(summary.dates, "Mar 12–15, 2026");
        assert_eq!(summary.team_count, 2);
        assert!(!summary.team_missing);
        assert!(summary.roster[1].is_viewer && !summary.roster[0].is_viewer);
    }

    #[test]
    fn a_team_absent_from_the_roster_is_told_so() {
        let roster = [team(254, "Cheesy Poofs")];
        let boston = event("2026mabil", "Boston");
        let summary = EventSummary::new(&boston, &roster, &[], Some(10101));
        assert!(summary.team_missing);

        let html = home(
            nav(Roles::SCOUT),
            EventPanel {
                summary: Some(summary),
                ..EventPanel::default()
            },
        );
        assert!(html.contains("Your team is not listed for this event yet."));

        // No team, nothing to be missing from.
        assert!(!EventSummary::new(&boston, &roster, &[], None).team_missing);
    }

    #[test]
    fn an_empty_database_says_how_to_fill_it() {
        let panel = EventPanel {
            none_loaded: true,
            ..EventPanel::default()
        };
        let lead = home(
            nav(Roles {
                is_lead_scout: true,
                ..Roles::SCOUT
            }),
            panel.clone(),
        );
        assert!(lead.contains("No events have been loaded yet."));
        assert!(lead.contains("/lead-scout#upstream"));

        let scout = home(nav(Roles::SCOUT), panel);
        assert!(scout.contains("A lead scout can load them."));
        assert!(!scout.contains("/lead-scout#upstream"));
    }

    pub(crate) fn scheduled(number: i32, played: bool) -> MatchRecord {
        MatchRecord {
            key: format!("2026mabil_qm{number}"),
            event_key: "2026mabil".into(),
            comp_level: tt_model::matches::CompLevel::Qualification,
            set_number: 1,
            match_number: number,
            red: [Some(10101), Some(254), None],
            blue: [Some(2), Some(3), Some(4)],
            red_score: None,
            blue_score: None,
            winner: None,
            played,
            scheduled_at: None,
            actual_at: None,
        }
    }

    #[test]
    fn user_supplied_values_are_html_escaped() {
        // Askama escapes by default; this test is here so that a future switch
        // to a raw filter cannot silently open an injection.
        let html = SignInPage {
            title: "Sign in".into(),
            nav: Nav::anonymous(true),
            email: "\"><script>alert(1)</script>".into(),
            error: "<img src=x onerror=alert(1)>".into(),
        }
        .render_html()
        .expect("render");

        assert!(!html.contains("<script>"));
        assert!(!html.contains("<img src=x"));
        // Askama emits numeric entities rather than named ones.
        assert!(html.contains("&#60;script&#62;"));
    }

    #[test]
    fn sign_in_preserves_the_email_across_a_failed_attempt() {
        let html = SignInPage {
            title: "Sign in".into(),
            nav: Nav::anonymous(true),
            email: "scout@example.com".into(),
            error: "Invalid email or password".into(),
        }
        .render_html()
        .expect("render");

        assert!(html.contains("scout@example.com"));
        assert!(html.contains("Invalid email or password"));
    }

    #[test]
    fn sign_up_announces_that_the_first_account_is_an_admin() {
        let html = SignUpPage {
            title: "Sign up".into(),
            nav: Nav::anonymous(true),
            name: String::new(),
            email: String::new(),
            team_number: String::new(),
            error: String::new(),
            first_account: true,
        }
        .render_html()
        .expect("render");
        assert!(html.contains("administrator"));
    }

    #[test]
    fn account_page_lists_every_role_badge() {
        let html = AccountPage {
            title: "Account".into(),
            nav: nav(Roles {
                is_admin: true,
                is_lead_scout: true,
                is_coach: true,
            }),
            user_name: "Sam".into(),
            user_email: "scout@example.com".into(),
            team_display: "10101".into(),
            role_labels: vec!["Admin", "Lead Scout", "Drive Coach"],
            error: String::new(),
            success: "Password changed".into(),
        }
        .render_html()
        .expect("render");

        assert!(html.contains("Admin"));
        assert!(html.contains("Lead Scout"));
        assert!(html.contains("Drive Coach"));
        assert!(html.contains("Password changed"));
    }

    // ── Error pages ───────────────────────────────────────────────────

    #[test]
    fn the_status_picks_the_wording_on_an_error_page() {
        assert_eq!(ErrorKind::for_status(404), ErrorKind::NotFound);
        assert_eq!(ErrorKind::for_status(405), ErrorKind::FormAddress);
        assert_eq!(ErrorKind::for_status(400), ErrorKind::Refused);
        assert_eq!(ErrorKind::for_status(422), ErrorKind::Refused);
        assert_eq!(ErrorKind::for_status(500), ErrorKind::ServerFault);
        assert_eq!(ErrorKind::for_status(503), ErrorKind::ServerFault);
    }

    #[test]
    fn an_error_page_says_what_happened_and_how_to_go_on() {
        for (status, heading, says) in [
            (404, "Page not found", "Nothing is at this address"),
            (405, "Nothing to show here", "Nothing was sent or changed"),
            (422, "That did not work", "reload that page and try again"),
            (500, "Something went wrong", "tell your lead scout"),
        ] {
            let html = ErrorPage::new(status, "/somewhere".into(), nav(Roles::SCOUT))
                .render_html()
                .expect("render");
            assert!(html.contains(&format!("<title>{heading} · TealTeam</title>")));
            assert!(html.contains(&format!("<h1>{heading}</h1>")), "{status}");
            assert!(html.contains(says), "{status}");
            assert!(html.contains(&format!("{status} · /somewhere")));
            assert!(html.contains(r#"<a class="btn btn-primary" href="/">"#));
            assert!(
                html.contains(r#"href="/submission""#),
                "the nav is there to go on from"
            );
        }
    }

    #[test]
    fn the_address_on_an_error_page_is_escaped() {
        let html = ErrorPage::new(404, "/<script>x</script>".into(), Nav::default())
            .render_html()
            .expect("render");
        assert!(!html.contains("<script>x"));
        assert!(html.contains("&#60;script&#62;x"));
    }

    #[test]
    fn a_failed_sync_is_announced_as_an_alert_and_a_good_one_as_a_status() {
        let page = |ok: bool| LeadScoutPage {
            title: "Lead Scout".into(),
            nav: nav(Roles::SCOUT),
            season_name: "Rebuilt".into(),
            upstream: UpstreamPanel {
                result_headline: "Sync finished".into(),
                result_ok: ok,
                ..UpstreamPanel::default()
            },
            stored: None,
            queue: None,
            reviewed: String::new(),
        };

        let failed = page(false).render_html().expect("render");
        assert!(failed.contains(r#"<div class="alert alert-error" role="alert">"#));

        let good = page(true).render_html().expect("render");
        assert!(good.contains(r#"<div class="alert alert-success" role="status">"#));
    }

    #[test]
    fn the_chip_renders_every_state_with_synced_shown() {
        let chips = LinkChips::default();
        let keys: Vec<&str> = chips.states.iter().map(|s| s.key).collect();
        assert_eq!(keys, ["synced", "syncing", "offline", "held"]);
        let shown: Vec<&str> = chips
            .states
            .iter()
            .filter(|s| s.shown)
            .map(|s| s.key)
            .collect();
        assert_eq!(shown, ["synced"]);
    }
}

# How TealTeam is built

*One short page on the whole system. For the rules an AI assistant must
follow, see [../CLAUDE.md](../CLAUDE.md).*

## The picture

```
           the laptop server (Linux, Docker)
           ├─ container "tealteam": tt-web + one SQLite database file
           └─ container "lan":      gives the Ethernet port 10.101.0.1,
                                    hands out addresses, answers tealteam.local
                                  |
                          one Ethernet cable
                                  |
              +-------------- network switch --------------+
              |            |            |                  |
        Chromebook    Chromebook    Chromebook   ...   phone on a USB
        (scout)       (scout)       (lead scout)       Ethernet adapter
                                                      (plugs in, updates
                                                       its saved pages,
                                                       unplugs and leaves)

   At the shop, before the event, the laptop has internet and pulls
   FIRST and The Blue Alliance data. At the event it has none.
```

- **Server**: one program, `tt-web`, in a Docker container on a Linux laptop
  (`Dockerfile`, `docker-compose.yml`). It serves every page and keeps all
  data in one SQLite file (a database that is a single file on disk) in the
  `tealteam-data` volume.
- **Event network**: the `lan` container (`deploy/docker/lan/lan.sh`) gives
  the laptop's Ethernet port the address 10.101.0.1, hands devices
  10.101.0.x addresses with no gateway (so no internet), and answers the name
  `tealteam.local`. Details: [event/DOCKER.md](event/DOCKER.md).
- **Chromebooks**: team-owned, wired, used by scouts and the lead scout in the
  Chrome browser. Nothing is installed on them.
- **Phones**: read only. Plugged into the switch for a minute to bring their
  saved pages up to date, then used away from the server.
- No Wi-Fi or other radio anywhere.

## Model, view, controller

TealTeam already is **model-view-controller** (MVC), a common way to split a
web app into three jobs:

| MVC part | Job | Where it lives here |
| --- | --- | --- |
| **Model** | What the data is, and the rules about it | `crates/tt-model`: events, teams, matches, users and the season form, and the rules for scoring, ranking, review, assignments and Compare. Kept by `crates/tt-storage` (the SQLite database, and the `Repo` trait in `src/repo.rs`, the list of storage operations); official data comes in through `crates/tt-official-data` |
| **View** | Turning data into HTML | `crates/tt-templates`: one struct per page, in its own file for the bigger pages (`assignments.rs`, `scouting.rs`, `team.rs`, `coach.rs`, ...) and in `src/lib.rs` for the rest; one template per page in `templates/pages/`; the shared frame in `templates/layout.html` |
| **Controller** | Taking a request, deciding what to do | `crates/tt-web`: the router, the handlers, one module per page or area, each holding what it reads from storage and how it fills in the template |

## The path of one request

Example: the lead scout opens one scouting form to review it,
`GET /lead-scout/submissions/42`.

1. **Router.** `router()` in `crates/tt-web/src/startup.rs` matches the
   address to `handlers::review_page`.
2. **Handler.** `review_page` in `crates/tt-web/src/handlers.rs` takes a
   `LeadScout` argument. That is an *extractor* in `crates/tt-web/src/auth.rs`:
   it reads the session cookie and refuses (sends the person home or to sign
   in) unless they have the lead-scout role. Role checks live only here.
3. **Feature module.** The handler calls `crates/tt-web/src/review.rs`, which
   gathers what the page needs.
4. **Storage.** `review.rs` asks `state.repo` (a `SqliteRepo`, from
   `crates/tt-storage/src/`) for the stored observation.
5. **Rules.** It hands the answers to `tt_model::review::answers`
   (`crates/tt-model/src/review.rs`), which puts them in form order using the
   season file.
6. **Template.** It fills a `ReviewPage` struct (`crates/tt-templates/src/lib.rs`)
   and renders `templates/pages/review.html`.
7. **Response.** The handler returns the HTML. A form post (approve, decline)
   answers with a redirect (status 303) to a page, so a reload never posts twice.

Every error page goes through `crates/tt-web/src/errors.rs`, so a person never
sees a blank screen.

Modules in `crates/tt-web/src/`, one per page or area: `home.rs`,
`teams.rs`, `notes.rs`, `graph.rs`, `compare.rs`, `coach.rs` (the drive
coach page), `scouting.rs`, `events.rs` (which event a page is about),
`accounts.rs`, `admin.rs`, `assignments.rs`, `picklist.rs`, `ranking.rs`,
`review.rs`, `standings.rs`, `upstream.rs`, `backups.rs`, `saved.rs` (pages
to keep offline), `shell.rs` (serves `sw.js` and `/offline`), `tls.rs`,
`sync.rs` (the change feed and live stream), `dev/` (the fake-data server and
its access checks).

## The pages

| Address | Who | What |
| --- | --- | --- |
| `/` | everyone | Home: the event and what is next |
| `/submission` | signed in | The scouting form for the next assigned robot |
| `/submission/mine` | signed in | My submissions: what this scout recorded, and what a lead made of it |
| `/teams`, `/notes` | signed in | Team pages and scouts' notes |
| `/graph`, `/compare` | signed in | A team's numbers match by match; teams side by side |
| `/paper` | signed in | The form as a printable sheet, made from the season file |
| `/help` | everyone | How to scout, what the chip and warnings mean |
| `/lead-scout/...` | lead scout | Review queue, assignments, rankings, point values |
| `/drive-coach` | coach | Our matches and the teams in them |
| `/pick-list` | lead scout or coach | The shared pick list |
| `/admin/users`, `/admin/db` | admin | Accounts and roles; a read-only database viewer |

## The data

All in one SQLite file. Tables are made by the numbered files in
`crates/tt-storage/migrations/` (`0011_simplify.sql` dropped the tables
of the removed offline machinery).

| Table | What it holds | Who writes it |
| --- | --- | --- |
| `users` | Accounts: name, email, password hash, team, roles | Sign-up; admins on `/admin/users` |
| `sessions` | Who is signed in on which browser (lasts 7 days) | Sign-in, sign-out |
| `devices` | Each Chromebook, with a name the lead gives it | The browser's check-in (`device.js`); the lead |
| `teams`, `events`, `event_teams` | FRC teams, events and who is at each | The FIRST/TBA sync |
| `matches` | The schedule and scores | The FIRST/TBA sync |
| `team_event_stats` | Rankings, OPR and similar per team per event | The sync; the lead typing rankings by hand |
| `scout_assignments` | Which scout (or Chromebook) watches which robot in which match | The lead scout |
| `observations` | One scout's form for one robot in one match: the answers as JSON, the form version, and the review state (waiting, approved, declined) | Scouts save; the lead reviews |
| `scouting_point_weights` | The lead's changes to the season file's point values | The lead on **Point values** |
| `pick_list_entries`, `pick_list_docs` | The pick list (the list rows, and the shared document they come from) | Lead scouts and coaches |
| `changes` | A log of every change to observations, assignments and the pick list | Database triggers, automatically |
| `upstream` | The raw FIRST and TBA answers the sync received | The sync |

## The scouting form is data

The form is described by the **season file**,
`crates/tt-model/seasons/season.json`, compiled into the program
(`CURRENT_SEASON_JSON` in `crates/tt-model/src/season.rs`). It lists sections,
and in each section the fields, in the order a scout fills them in. Field
types are `select` (pick one), `counter` (a number with + and -), `toggle`
(yes/no) and `text`. Options and counters carry points, so the same file is
also the scoring rubric. A counter with negative points is "lower is better"
on Compare.

From that one file:

- the form is drawn (`tt_templates` `ScoutForm`, `templates/form_field.html`),
  and so is the paper sheet (`/paper`);
- a posted form is read back into answers (`tt_model::form`), with one message
  per field when something is wrong;
- the answers are checked (`SeasonSchema::validate_payload`) and stored in
  `observations.payload` as JSON, with the file's `version` in
  `observations.schema_version`;
- scores, rankings, Graph, Compare and team pages are worked out
  (`SeasonSchema::score`, `tt_model::ranking`, `tt_model::graph`,
  `tt_model::compare`, `tt_model::profile`). **These count only observations on
  the current version**, so answers from an older form never get mixed in.
  The review page still shows every answer, old fields included.

`tt-web check-season [file]` prints the form a file makes in plain words, or
what is wrong with it. Tests use a frozen copy,
`crates/tt-model/seasons/fixture.json`; the fake-data server and the load test
make answers for whatever the season asks (`SeasonSchema::sample_payload`).
So a new season needs no Rust change. How to change it:
[guides/NEW_SEASON.md](guides/NEW_SEASON.md) and
[guides/NEW_FORM_FIELD.md](guides/NEW_FORM_FIELD.md).

## Live updates

Every write to `observations`, `scout_assignments` or `pick_list_entries`
fires a database trigger that adds a row to `changes` (migration
`0004_changes.sql`). The server sends those rows to open pages as
**server-sent events** (a connection the browser keeps open and the server
writes to) at `GET /api/sync/stream` (`stream` in `crates/tt-web/src/sync.rs`).
Scripts listen and refresh the part of the page that changed:

- `assignment-watch.js`: tells a scout their robot was reassigned;
- `grid-live.js`: keeps the lead's assignment grid current;
- `pick-live.js`: redraws the pick list when someone else edits it;
- `live.js`: refreshes marked parts of a page on a timer.

Without JavaScript the pages still work; they just do not update by themselves.

## Keeping a save safe

1. **Draft.** `draft.js` writes the form to the browser's local storage a
   moment after every change, under one key per scout, match, robot and form
   version. A reload, crash or flat battery brings the answers back.
2. **One press.** Save posts to `POST /api/submission` (`submit_observation`
   in `handlers.rs`, then `scouting::submit`). A success redirects to the next
   assignment. A form with a mistake comes back with the answers kept.
3. **Outbox.** If the server does not answer, `outbox.js` keeps the form's own
   post in local storage (`tt-outbox:v2:{user id}`, one per scout), tells the
   scout it is **held on this device, not saved**, and sends it again to the
   same `POST /api/submission`, as the signed-in scout, until the server
   redirects to the confirmation. A form the server will not take is shown as
   **Not saved** with **Open it to fix** and **Throw it away**. If the sign-in
   has lapsed, the form stays held and the scout is told to sign in. Each
   form has a record id made when it was drawn, so a form sent twice is
   stored once. This works over plain http.
4. **Disk.** SQLite runs with `synchronous=FULL`: a save is on disk before the
   scout is told "saved".

## Offline viewing (phones)

A **service worker** is a small script the browser keeps that can answer page
requests when the server is out of reach. Browsers only allow one over HTTPS,
which is why the server has HTTPS (below).

1. A signed-in page runs `static/js/saved.js`, which asks
   `GET /api/offline/pages` (`list` in `crates/tt-web/src/saved.rs`) for the
   pages worth keeping for this person at this event, and a stamp that
   changes whenever the event's data does.
2. When the stamp differs from the device's copy, the service worker
   (`crates/tt-web/src/sw.js`) fetches and keeps every page on the list:
   home, help, the teams list and every team's page, notes, Graph, My
   submissions, Compare (four copies, one per window of matches), and by role
   the drive coach page, the pick list and rankings.
3. Away from the server, a kept page shows a banner **Saved copy from
   <time>** and reloads itself when the server answers. An address with no
   copy shows the offline page.
4. Signing out empties the copy. The account page shows **Offline copy: N
   pages, saved <time>**.

A kept page cannot ask the server anything. So **Graph** carries every team's
numbers inside the page (drawn by `graph.js`), and the kept **Compare** is
`/compare?...&all=1`, which carries every team; `compare.js` then picks
teams, the reference team and the rest with no server.

To make another read-only page available offline: add its path to
`SAVED_PATHS` and its address to `pages_for` in `saved.rs`.

## Sign-in and roles

- Passwords are hashed with Argon2id (`crates/tt-web/src/auth.rs`). A session
  cookie (`tt_session`) lasts 7 days, the whole event
  (`tt_model::user::SESSION_DURATION`).
- The **first account made on a fresh server is the admin.** Admins set
  everyone else's roles on `/admin/users`.
- Roles (`tt_model::user::Roles`): everyone is a **scout**; **lead scout**
  (assign, review, rankings, point values); **coach** (drive coach page);
  **admin** (accounts, the database viewer `/admin/db`). Lead scouts and
  coaches together may edit the pick list (`Strategist`).
- A scout's free-text notes are shown only to their own team.
- "Sign out everywhere" on the Assignments page deletes that person's
  sessions.

## FIRST and The Blue Alliance

`crates/tt-official-data` holds the clients (`first.rs`, `tba.rs`), the code
that reads their replies (`parse.rs`), whether the server can reach the
internet (`connectivity.rs`) and the sync (`sync.rs`). The server's background loop (`crates/tt-web/src/upstream.rs`)
pulls TBA every 2 minutes during an event and every 3 hours otherwise, and
fills the schedule from FIRST when TBA has none. Keys come from `docker.env`
(`FIRST_API_USERNAME`, `FIRST_API_KEY`, `TBA_AUTH_KEY`).

**At the event there is no internet.** So at the shop, run
`tt-web bulk-load`: it pulls everything the keys allow and prints counts per
event. At the event, the lead can type rankings in by hand
(`/lead-scout/rankings/enter`) from the venue screen.

## Backups

- Every 10 minutes the server copies the database into `BACKUP_DIR` (default:
  a `backups` folder beside the database, `/data/backups` in Docker) and keeps
  a day of copies (`tt_storage::backup`, `crates/tt-web/src/backups.rs`).
- `tt-web backup <folder>` makes a fresh copy and checks it opens. Safe while
  the server runs.
- `tt-web check-backup [file]` restores a copy (default: the newest) into a
  scratch database and says what is in it.
- In Docker they run as `docker compose exec tealteam tt-web ...`.

## HTTPS

`crates/tt-web/src/tls.rs`. On first start the server makes its own
certificate authority (CA: the thing that vouches for a website's identity)
and a certificate, in a `tls` folder beside the database. Each device trusts
the CA once, from `/ca.crt`. HTTPS runs on `TLS_PORT` (default 8443, published
as 443 by Docker) beside plain HTTP on `PORT` (8080, published as 80). If
HTTPS fails, HTTP keeps working.

## Checks

- `./check.sh`: formatting, lint (clippy), every Rust test, the build.
- `./check.sh --browser`: also `crates/tt-web/tests/browser/run-all.sh`, which
  runs the outbox, saved-pages, compare-saved and agenda tests in headless
  Chromium. `graph.mjs` and `update-banner.mjs` are run by hand.
- `cargo run -- dev --check`: the access and data-sharing checks on fake data
  (also run by `cargo test`).

Where the Rust tests are: most sit at the bottom of the file they test, in a
`mod tests` block. Two are too long for that and have files of their own:
`crates/tt-web/src/startup/tests.rs` (the router and the health check) and
`crates/tt-web/src/startup/flow_tests.rs` (whole visits through the real
router, against a fresh in-memory database). In `crates/tt-templates/src/`,
a page with its own file (`assignments.rs`, `scouting.rs`, `team.rs`,
`coach.rs`, ...) keeps its tests there; the shared test helpers (`nav`,
`team`, `scheduled`) are in the tests at the bottom of `lib.rs`.

## What was removed

The simplification removed: the browser-side database and its wasm build,
offline sign-in tokens, the late-push endpoint and the refused queue, the
downloadable scouting page, the QR-code handoff, browser-side FIRST/TBA
fetching, the phone-tether watch, the Raspberry Pi setup and FTC support.
The code is in git history on branch `rebuild` (up to commit `3cea503`); the
reasons are in [plan/SIMPLIFY_PLAN.md](plan/SIMPLIFY_PLAN.md); the Pi
documents are in [legacy/pi/](legacy/pi/).

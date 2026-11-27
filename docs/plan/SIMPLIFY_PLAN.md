# Simplify plan

*Decided 2026-11-09. Branch `simplify`, cut from `rebuild`. This is the list to
work from until it is finished; then it moves to `docs/legacy/`.*

## Why

TealTeam is being handed to a student who will probably not know how to code
and will maintain it through an AI assistant. The rebuild works, but it carries
far more machinery than an event needs. Each piece below was reviewed against
what the team actually does at an event, and the pieces nobody needs are being
removed so that what is left is small enough to keep working.

## What the team needs (the requirements)

1. **FRC only.** The FTC branches were a test of concepts, not a product.
2. **A laptop is the server**, not a Raspberry Pi. It has a battery, a clock
   and a screen, and it is what every rehearsal ran on.
3. **Scouts use wired Chromebooks** (team-owned, unmanaged). Scouting must be
   as simple as possible: press Save once.
4. **A save is never lost quietly.** If the server does not answer, the form is
   held on the Chromebook, the scout is told so, and it sends itself when the
   server is back. Scouting with no server at all (opening new forms offline)
   is *not* needed.
5. **The drive and strategy team read data on phones away from the server.**
   They plug the phone into Ethernet, open the app, it brings its copy up to
   date, and they leave. Away from the server they can open any team, the
   rankings, the coach schedule, the notes, the pick list, and use **Graph and
   Compare with any teams they choose**. Read-only.
6. **Nice to have:** a scout can see their own past submissions offline.
7. No Wi-Fi, hotspot, Bluetooth or other radio for event data (E143).

## The design after this plan

| Part | How it works |
| --- | --- |
| Pages | Rendered by the server (Askama), as now |
| Live updates | The server's change log and `/api/sync/stream` (SSE), as now |
| Scouting safety | `draft.js` keeps answers; `outbox.js` holds a form the server did not answer and resends it through the ordinary `POST /api/submission` with the ordinary session |
| Sign-in | A session cookie that lasts the whole event (7 days, was 24 hours) |
| Offline viewing | One small service worker saves the server's read-only pages and shows them, marked with their age, when the server is out of reach |
| Offline Graph and Compare | Each page carries every team's numbers inside it, and a script picks what to show, so a saved copy stays interactive |
| HTTPS | Kept: a browser only allows a service worker over HTTPS. The server's own certificate authority, trusted once per device |
| Pick list | The collaborative (`yrs`) list, as now |
| Fallback | The printed paper sheet |

Workspace afterwards: `tt-core` (rules), `tt-repo-sqlite` (storage),
`tt-templates` (pages), `tt-upstream` (FIRST and TBA), `tt-web` (the server),
`tt-load` (the load test). One `cargo build`, no wasm.

*(Renamed on 2026-11-27 so the names say what each part does: `tt-model`
(the M in MVC; briefly `tt-rules`),
`tt-storage` (which also took in `tt-repo`), `tt-templates`,
`tt-official-data`, `tt-web` and `tt-load-test`. `tt-pages` was folded into
`tt-web`. The names elsewhere in this plan are the old ones.)*

## What is removed, and why it is safe

| Removed | Why |
| --- | --- |
| `tt-client` (SQLite in the browser, a second copy of every query) | Requirement 5 is read-only; saved pages cover it |
| `tt-pages` as a crate, the wasm32 build, `wasm-bindgen`, `deploy/build-client.sh` | Only existed so pages could be made in the browser. The page builders move into `tt-web` |
| Snapshots (`/api/sync/snapshot`, `snapshot.js`) and the device's pull (`/api/sync/pull`, `sync.js`) | Fed the browser database |
| Offline tokens (`tt_core::token`, `tt-web/src/token.rs`, `token.js`, `token_key`, `token_epochs`) | Existed so a device could write with a lapsed session. A week-long session replaces them |
| The late-push endpoint (`push.rs`) and the lead's refused queue (`refused.rs`, `refused_entries`) | The outbox now uses the ordinary save; a form the server rejects is shown to the scout |
| The downloadable scouting page (`scout_file.rs`, `scout-file.js`) | Offline scouting is not needed (requirement 4) |
| The QR handoff (`handoff.rs`, `tt_core::qr`, `handoff.js`, `scan.js`, `receive.js`, `qr.js`, `hmac.js`, vendored zxing, `handoff_scans`) | Same |
| Browser-side FIRST/TBA fetching (`courier.js`, `bundle.rs`, `bundle_imports`) and the phone-tether watch (`tether.rs`) | Policy forbids an uplink at the event; the laptop syncs before leaving the shop |
| The Raspberry Pi scripts and guides (`deploy/pi/`, `PI_NETWORK.md`, `PI_STORAGE.md`) | Requirement 2. Archived to `docs/legacy/`, not deleted |

Database tables are dropped by **new** migrations. Never edit an applied one.

## Steps, in order

Each step ends with `./check.sh` passing and one commit.

- [ ] **0. Hardware check (needs people, not code).** One iPhone and one
  Android phone on a USB Ethernet adapter, plugged into the switch with the
  laptop server and no internet on that cable. Do they open the app? If either
  refuses a wired network with no internet, stop and rethink requirement 5's
  transport before step 5.
- [x] **1. Baseline.** `./check.sh --fast` on the untouched branch; record the
  result here.
- [x] **2. Remove the uplink extras:** courier, bundle import, tether watch.
- [x] **3. Remove the downloadable page and the QR handoff.**
- [x] **4. Simplify the outbox.** `outbox.js` resends through
  `POST /api/submission`; session lifetime to 7 days; remove push, refused
  queue and offline tokens. "Sign out everywhere" becomes "delete this
  person's sessions".
- [x] **5. Remove the browser client.** Delete `tt-client`; move `tt-pages`
  into `tt-web`; remove snapshot and pull; drop the wasm steps from
  `check.sh`, CI and the deploy scripts. *(Done. `tt-pages` stayed its own
  crate at first; it was folded into `tt-web` on 2026-11-27.)*
- [x] **6. Saved pages.** A new, small `sw.js`; a server list of the pages to
  save for an event with a version stamp; an age banner on a saved page; a
  **My submissions** page.
- [x] **7. Compare.** Bring `/compare` from `ftc-biobuzz` (FRC, three robots a
  side) with its numbers inside the page, as Graph has, so it works from a
  saved copy.
- [x] **8. Laptop server.** Bring the laptop setup, the operator terminal
  (`tt-ops`), the Docker packaging and the printable paper kit from the FTC
  branches, made program-neutral. Archive the Pi material. Rewrite
  `SETUP_GUIDE.md` and the runbook for the laptop. *(Docker and the event
  network came over; `tt-ops` and the Python paper kit did not, and `/paper`
  replaces the kit. The laptop guide is `docs/guides/EVENT_SETUP.md`. See
  Results.)*
- [x] **9. A season is a data file.** The server reads `seasons/<year>.json`
  from a folder at start (the built-in one is the fallback), and
  `tt-web check-season <file>` says what is wrong with one in plain words.
  *(Built differently: one compiled-in `seasons/season.json`, not read from a
  folder. See Results.)*
- [ ] **10. One trunk.** Merge to `main`; CI on every branch; the browser tests
  run from `check.sh`; CI attaches a ready-to-run build to each release.
  *(All built except the merge to `main`, which is the maintainer's call.)*
- [x] **11. Documents for the next maintainer.** `CLAUDE.md`,
  `ARCHITECTURE.md`, three walk-throughs (new season, new form field, event
  setup), `ACTION_ITEMS.md` cut to open work with the history archived.

## Results

*(Filled in as steps finish.)*

**1. Baseline, 2026-11-09.** `./check.sh --fast` on `rebuild` at `3cea503`:
formatting, clippy, 753 tests and the binary build all pass, none failed or
ignored. The wasm builds and the eleven browser tests were not run.

**2. Uplink extras removed, 2026-11-09.** Gone: the phone-tether watch
(`tether.rs`, `TETHER_INTERFACES`), the bundle import (`/api/sync/bundle`,
`/api/upstream/key`, `tt_repo_sqlite::bundle`, `tt_upstream::project`) and
the browser's own TBA fetching (`courier.js`, `tt_client::courier`).
`./check.sh --fast` passes with 724 tests (29 fewer: the removed features'
own), and `tt-client` still builds for wasm32. The `bundle_imports` and
`sync_state` tables stay until step 5 drops them in one new migration.

**3, 4, 5 and most of 6, 2026-11-09.** Done together, because the pieces
referred to each other.

- Gone: `tt-client`; the downloadable page; the QR handoff; the late-push
  endpoint; the refused queue; offline tokens; snapshots; the wasm build
  (`deploy/build-client.sh`, the wasm steps in `check.sh` and CI, the wasm
  target in `rust-toolchain.toml`). Migration `0011_simplify.sql` drops their
  six tables.
- `static/js/outbox.js` rewritten: a held form is the form's own post, resent
  to `POST /api/submission` as the signed-in scout. A form the server will not
  take is shown to the scout with a link that opens it. Sessions last 7 days.
  "Sign out everywhere" deletes the person's sessions.
- Saved pages: `src/sw.js` rewritten, `static/js/saved.js` and
  `tt-web/src/saved.rs` (`GET /api/offline/pages`) added, an age banner in the
  layout, a status line on the account page.
- CI now runs on every branch.

Checked: `./check.sh` passes with 663 tests. In headless Chromium:
`outbox.mjs` 26 checks, `saved-pages.mjs` 19, `agenda.mjs` 15, `graph.mjs`
14, all passing. `update-banner.mjs` was not run (it needs two builds).
Nothing was tried on a real Chromebook or phone.

Not done yet, to finish these steps:

- **My submissions** page (step 6).
- Leftovers that are dead but harmless: `tt_model::link`'s "needs review"
  state; comments that cite removed features by their old IDs. (`MatchChoice`,
  the wasm branches, the scanner and QR styles and `TETHER_INTERFACES` were
  removed by 2026-11-27.)
- The `upstream` log table is still written by the sync. Nothing reads it
  back now except the saved-pages stamp; decide in step 8 whether to keep it.
- The browser tests are still run by hand (step 10).

**6 to 10, 2026-11-10.**

- **6, My submissions:** `/submission/mine` lists what the signed-in scout
  recorded, with each answer and what a lead made of it; linked from the
  Scout page and kept in the device's saved copy.
- **7, Compare:** brought over, FRC. Online the server works a comparison
  out as before. The copy a device keeps (`/compare?...&all=1`) carries every
  team with each number as data, and `static/js/compare.js` shows the chosen
  teams and works out the best marks, box plots and leads. "Lower is better"
  now comes from the season file: a counter with negative `points_each`.
  `tests/browser/compare-saved.mjs` holds the script to the server's page
  cell by cell for five different choices, then uses it with the server
  stopped.
- **8, the server:** Docker is the supported way (`Dockerfile`,
  `docker-compose.yml`, `deploy/docker/lan/`): one container is the server,
  one gives the laptop's Ethernet port the event LAN (10.101.0.1, addresses,
  the name `tealteam.local`). The Raspberry Pi scripts and guides are in
  `docs/legacy/pi/`. **Not brought over:** the operator terminal (`tt-ops`,
  about 5,000 lines of its own; `docker compose` commands cover its job), and
  the Python paper kit, replaced by `/paper`, a printable sheet made from the
  season file. **Not verified:** the Docker build was not run (no access to
  Docker here); it is the first thing to try.
- **9, the season:** one file, `crates/tt-model/seasons/season.json`,
  compiled in. Not read from a folder at start, as this plan first said: with
  Docker the server is rebuilt from the checkout anyway, and a compiled-in
  file is checked by `./check.sh` before it can reach an event.
  `tt-web check-season [file]` says in plain words what form a file makes or
  what is wrong with it. Tests are written against a frozen
  `seasons/fixture.json`; the fake-data server, the load test and the access
  checks answer whatever the season asks (`SeasonSchema::sample_payload`).
  Proven by swapping in a made-up game with different fields: every check
  passed with no code change.
- **10:** `./check.sh --browser` runs four browser tests after the Rust
  ones (`tests/browser/run-all.sh`); CI runs on every branch;
  `.github/workflows/release.yml` builds a release on a `v*` tag (not yet
  tried). Merging to `main` and tagging are the maintainer's call.

Checked on 2026-11-10: `./check.sh --browser` passes: 678 Rust tests, and 77
browser checks (outbox 26, saved pages 19, Compare 17, assignments 15).
`graph.mjs` and `update-banner.mjs` are still run by hand and are written
against the 2026 form.

Leftovers, harmless: `tt_model::link` has an unused "needs review" state;
some comments cite removed features by their old IDs.

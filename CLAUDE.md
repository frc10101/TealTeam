# TealTeam: instructions for AI assistants

Read this first, every session. The person you are working with maintains this
app but is probably **not a programmer**. They are a high-school student on FRC
team 10101.

## What the app is

TealTeam is the team's scouting app for FIRST Robotics Competition (FRC)
events. FRC only. One Linux laptop is the **server**, running in Docker.
Scouts sit in the stands with wired Chromebooks and fill in one form per robot
per match. The lead scout checks each form (approve or decline), hands out
which robot each scout watches, and builds the pick list. The drive and
strategy team read the numbers (team pages, rankings, Graph, Compare, the pick
list) on phones, from a copy saved while the phone was plugged in. Official
match data comes from the FIRST Events API and The Blue Alliance (TBA), loaded
at the shop before the event. Design: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Rules that must never be broken

1. **No radio for event data.** No Wi-Fi, hotspot, Bluetooth, cellular tether
   or any other wireless link carries event data. Every device is on a cable to
   one network switch. (FRC rule E143 and team policy.)
2. **The laptop server is on a wired network with no internet at the event.**
   Nothing may need the internet while the event runs.
3. **Nothing is loaded from the internet at runtime.** No CDN scripts, web
   fonts or remote images. Every file the browser needs is compiled into the
   server binary (`crates/tt-web/static/`).
4. **A scout saves with one press.** Never add a step, a pop-up or a second
   confirm to saving a scouting form.
5. **A save is never lost quietly.** If the server does not answer, the form is
   held on the Chromebook (`static/js/outbox.js`), the scout is told, and it
   is sent when the server is back.
6. Phones only **read**. Scouting and lead-scout work happen on Chromebooks.

## Workspace layout

A Rust "workspace" is one project made of several parts called **crates**.
The root `Cargo.toml` has a comment describing each.

| Crate | What it is |
| --- | --- |
| `crates/tt-model` | The model: what the data is (events, teams, matches, users, the season form) and the rules about it (scoring, ranking, review, assignments, Compare). No database, no web. |
| `crates/tt-storage` | Storage: the SQLite database, its migrations, backups, and the list of storage operations the server calls (the `Repo` trait, in `src/repo.rs`). |
| `crates/tt-templates` | The pages: HTML templates (Askama) and the data each one needs. |
| `crates/tt-official-data` | FIRST and The Blue Alliance: fetching, reading their replies, and whether the server can reach the internet. |
| `crates/tt-web` | The server: web addresses (routes), sign-in, handlers, each page's code (what it reads and shows), saved pages, the browser scripts. |
| `crates/tt-load-test` | The load test (many fake scouts saving at once). Not used at events. |

The crates follow **MVC** (model, view, controller): `tt-model` is the
model (the data and its rules), `tt-templates` is the view (what a page looks
like), and `tt-web` is the controller (it takes a request, asks storage and
the model, and fills in a view). `tt-storage` keeps the model's data and
`tt-official-data` brings it in. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

The season's form is **one file**, `crates/tt-model/seasons/season.json`,
compiled into the program. `crates/tt-model/seasons/fixture.json` is a frozen
form the tests use: **never edit it for a new game.**

The open work is [docs/plan/ACTION_ITEMS.md](docs/plan/ACTION_ITEMS.md). What
the simplification did, and why, is in
[docs/plan/SIMPLIFY_PLAN.md](docs/plan/SIMPLIFY_PLAN.md); where an older
document disagrees with it, the plan wins.

## Commands

Run from the repository root.

| Task | Command |
| --- | --- |
| Run the server on fake data (every role, password `dev`) | `cargo run -- dev` (then open http://localhost:8080) |
| Same, starting from new fake data | `cargo run -- dev --fresh` |
| Check the season file and print the form in plain words | `cargo run -- check-season` (or `cargo run -- check-season path/to/file.json`) |
| Run every check (formatting, lint, tests, build) | `./check.sh` |
| Same, plus the browser tests (needs chromium, node 20+, sqlite3; on Windows use the Docker row below) | `./check.sh --browser` |
| The fake-data server, in Docker (Windows, Mac or Linux) | `docker compose -f docker-compose.dev.yml up --build` (see [docs/guides/RUN_WITH_DOCKER.md](docs/guides/RUN_WITH_DOCKER.md)) |
| Every check in Docker, with the browser tests (works on Windows) | `docker compose -f docker-compose.dev.yml run --rm check --browser` |
| Build the release binary | `cargo build --release --locked -p tt-web` (makes `target/release/tt-web`) |
| Run the event server (Linux event laptop only) | `sudo docker compose up -d --build` (see [docs/event/DOCKER.md](docs/event/DOCKER.md)) |
| See the server's commands | `cargo run -p tt-web -- help` |

CI (`.github/workflows/ci.yml`) runs on every branch. Pushing a `v*` tag runs
`.github/workflows/release.yml`, which attaches a Linux x86_64 `tt-web` to a
GitHub release.

## Rules of the road

- **Run `./check.sh` before you say anything is done.** If it fails, it is not
  done. After changing a page, a script in `static/js/` or `sw.js`, run
  `./check.sh --browser`. Say which checks you ran and what passed.
- **Never edit a migration that has been applied** (any file already in
  `crates/tt-storage/migrations/` on `main` or on the event laptop). It
  changes the file's checksum and the server refuses to start. Add a new
  numbered file instead. Tables are dropped by a new migration, too.
- **A new season is a data file, not Rust.** Change `season.json`, not the
  code; no test, fake data or check names a field. If a season seems to need
  a code change, stop and explain why to the maintainer first.
- **Never rename a field key in the season file.** Old answers are stored
  under it. See [docs/guides/NEW_FORM_FIELD.md](docs/guides/NEW_FORM_FIELD.md).
- **Pages that work without JavaScript must keep working without it.** Scripts
  in `crates/tt-web/static/js/` only add to a page; the plain HTML form must
  still submit.
- **A page shown from a saved copy cannot ask the server.** A read-only page
  whose content depends on what the reader picks (Graph, Compare) carries
  every choice's numbers inside it and switches in the browser.
- **Access control lives in the handler's signature.** A handler that takes
  `LeadScout`, `Coach`, `Strategist` or `Admin` (from `crates/tt-web/src/auth.rs`)
  cannot run without that role. Do not check roles inside the body instead.
- **Plain words in everything a student reads**: page text, error messages,
  `/help`, documents. Short sentences. No unexplained jargon.
- **Ask first** before deleting data, dropping a table, resetting a database,
  running `docker compose down -v`, or touching the event laptop's database
  or `docker.env`.
- Never put API keys, passwords or the certificate authority folder (`tls/`)
  in git, in chat or in a document.
- Do not add a dependency on a web service, a CDN or a new background process
  without asking.
- Keep it small. The plan removed a lot on purpose. Do not bring back
  offline scouting, QR codes, a browser database, a downloadable page, the
  Raspberry Pi setup or FTC support.

## Where each kind of change goes

| Change | Start here |
| --- | --- |
| A new FRC season (January) | [docs/guides/NEW_SEASON.md](docs/guides/NEW_SEASON.md) |
| Add or change one form field | [docs/guides/NEW_FORM_FIELD.md](docs/guides/NEW_FORM_FIELD.md) |
| Set up the laptop server, run an event | [docs/guides/EVENT_SETUP.md](docs/guides/EVENT_SETUP.md) |
| A page's text or layout | `crates/tt-templates/templates/pages/<page>.html` and its struct in `crates/tt-templates/src/` |
| What a page shows | the page's module in `crates/tt-web/src/` (for example `review.rs` or `teams.rs`) |
| A rule (scoring, ranking, review, Compare) | `crates/tt-model/src/<rule>.rs`, with a unit test there |
| A new web address | `router()` in `crates/tt-web/src/startup.rs`, a handler in `crates/tt-web/src/handlers.rs`, and a row in `routes()` in `crates/tt-web/src/dev/checks.rs` |
| Make a read-only page readable offline | add its path to `SAVED_PATHS` and its address to `pages_for` in `crates/tt-web/src/saved.rs` |
| A database change | a new file in `crates/tt-storage/migrations/`, then the query in `crates/tt-storage/src/` |
| A setting | `crates/tt-web/src/config.rs`, `.env.example` and `docker.env.example` |
| The Docker setup | `Dockerfile`, `docker-compose.yml`, `deploy/docker/lan/` (event); `docker-compose.dev.yml`, `deploy/docker/check/` (practice and checks) |

## How to talk to the maintainer

- They are not a programmer. Explain what you changed and why in plain words,
  the way you would to a smart 14-year-old. Define any technical word you use.
- Always say **what was tested and what was not** (for example: "`./check.sh`
  passed; I did not try it on a real Chromebook").
- Before a risky step (deleting, migrating, anything on the event laptop), say
  what could go wrong and ask.
- If a request would break one of the rules above, say so and offer another
  way. Do not quietly do it.
- Keep answers short. Give numbered steps when they need to do something.

## AssemblyLine (multi-agent workflow)

Larger work runs through AssemblyLine: plan → code ⇄ review → merge. The main
session is the **manager**. It breaks work into chunks in the queue file and
spawns the agents in `.claude/agents/`. It doesn't write the code itself.
Project settings (gates, lanes, bookkeeping, push policy) are in
`.claude/assembly-line.md`. Guard rules are in `.claude/assembly-line.guard`.

| Agent | Model | Does | Writes |
|---|---|---|---|
| `al-planner` | opus | turns one chunk into a plan a coder can follow cold | `.assemblyline/plans/<chunk>.md` |
| `al-coder` | sonnet | implements the plan in its own worktree and commits there | code on its worktree branch |
| `al-reviewer` | opus | reviews the diff against the plan and rules, runs the full gate | `.assemblyline/reviews/<chunk>-r<N>.md` |
| `al-git` | haiku | merges approved work, does bookkeeping, re-runs the gate, cleans up | the default branch and the queue |

Manager loop, per chunk:
1. Wait until the chunk's deps are merged and its lane is free.
2. Planner: write the plan.
3. Coder: spawn with `isolation: "worktree"`.
4. Reviewer, round N. On CHANGES, send the coder the review path with
   SendMessage (same agent, so it keeps its context), then review round N+1.
   On ESCALATE, bring the chunk to the user.
5. On APPROVE, run the git agent, one at a time.

Agents hand off by **file path** and return reports of at most 8 lines. The
manager doesn't read plans, diffs or reviews unless a chunk escalates.

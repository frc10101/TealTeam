# AssemblyLine project config

Every AssemblyLine agent reads this file first. Keep it short: it is loaded by
every planner, coder, reviewer and git agent.

## Project
- Main checkout: `C:/Users/Willi/Dev/Robotics/CriticalHit/TealTeam`
  (Git Bash spells it `/c/Users/Willi/Dev/Robotics/CriticalHit/TealTeam`;
  `git rev-parse --show-toplevel` prints the `C:/...` form). Windows 11, Git Bash.
- Default branch: `main`
- Project rules: `CLAUDE.md` (read it all; its "Rules that must never be
  broken" and "Rules of the road" are blockers). Open work:
  `docs/plan/ACTION_ITEMS.md`.

## Handoff
- Handoff dir: `C:/Users/Willi/Dev/Robotics/CriticalHit/TealTeam/.assemblyline` (gitignored)
  - `plans/<chunk>.md`, `reviews/<chunk>-r<N>.md`, `reviews/<chunk>-r<N>-response.md`
- Queue file: `docs/QUEUE.md` (committed; the git agent marks chunks merged)

## Gate
Each worktree builds in its OWN `target/` folder. Never set `CARGO_TARGET_DIR`
to a shared folder: cargo then runs test programs another worktree built, so a
gate can test the wrong code (found in A0 review). Slower first build, correct results.
- Fast (coder, before every commit):
  `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
- Full (reviewer in the worktree; git agent on main after merge): `./check.sh`
- Known Windows-only failures on main (CI is Linux and passes). Baseline:
  `cargo test --workspace --no-fail-fast` on main = 671 passed, 7 failed:
  tt-storage `tests::a_backup_restores_into_a_fresh_database_with_everything_in_it`
  (fixed by A0), and in tt-web `assets::tests::every_file_under_static_is_compiled_in`,
  `backups::tests::the_copy_command_writes_restores_and_reports`,
  `backups::tests::timed_backups_sit_beside_the_database_unless_named`,
  `config::tests::https_is_on_by_default_with_our_own_ca_beside_the_database`,
  `dev::tests::the_production_data_directory_is_refused_even_if_it_does_not_exist_yet`,
  `startup::flow_tests::coverage_shows_who_recorded_who_missed_and_what_nobody_watched`
  (chunk A5 fixes these). Until A5 merges, run tests with `--no-fail-fast`
  (cargo stops at the first failing crate otherwise) and treat only failures
  outside this list as a red gate. `./check.sh` stops at the test step, so the
  reviewer and git agent also run `cargo build --workspace` themselves.
- Browser tests (`./check.sh --browser`) **cannot run on this machine** (no
  chromium, node or sqlite3). A chunk that changes a page, `static/js/` or
  `sw.js` behaviour must say so in its report as "browser tests not run".
  Comment-only changes to those files are fine.

## Release bookkeeping (git agent only; coders never touch these)
- Version: none. The workspace has no shared version to bump; leave
  `Cargo.toml` versions alone.
- Changelog: none. The merge commit message is the record.
- Open-work list: when a chunk finishes an item in
  `docs/plan/ACTION_ITEMS.md`, the git agent deletes that item's line (the
  file says: "When something here is done, delete its line"). Coders never
  edit `ACTION_ITEMS.md`.

## Docs that must change with code
- `docs/ARCHITECTURE.md` when a route, crate boundary or data flow changes.
- `docs/guides/NEW_SEASON.md` / `NEW_FORM_FIELD.md` when the season file's rules change.
- `routes()` in `crates/tt-web/src/dev/checks.rs` when a web address is added or removed.

## Commits
- Message: `<chunk>: <summary>` (plain words; say what and why)
- Trailer lines:
  ```
  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
  ```
- Merge strategy: `git merge --no-ff`
- Push policy: local only (the user pushes)

## Limits
- Review round cap: 3 (the next verdict after that is ESCALATE)
- Max coders in flight: 2, and at most one per lane

## Lanes (chunks in the same lane touch the same files: one coder at a time)
- `storage`: `crates/tt-storage/src/backup.rs`
- `model`: `crates/tt-model/src/link.rs`, `crates/tt-web/static/js/link.js`, the link banner template
- `season`: `crates/tt-model/seasons/season.json`
- `sync`: `crates/tt-web/src/sync.rs`, `startup.rs`, `startup/flow_tests.rs`, `dev/checks.rs`, `crates/tt-load-test/`
- `comments`: comment-only edits across `crates/` (runs after the other lanes merge)

## Safety rules the reviewer treats as blockers
- Never edit a file already in `crates/tt-storage/migrations/`; add a new one.
- Never edit `crates/tt-model/seasons/fixture.json`.
- Never rename a field key in `season.json`.
- No internet at runtime: no CDN, web font or remote file; no new web-service dependency.
- Saving a scouting form stays one press; the outbox (`static/js/outbox.js`) behaviour must not change.
- Pages that work without JavaScript keep working without it.
- Access control stays in handler signatures (`LeadScout`, `Coach`, `Strategist`, `Admin`).
- Plain words in anything a student reads.
- Do not bring back offline scouting, QR codes, a browser database, a downloadable page, the Pi setup or FTC.

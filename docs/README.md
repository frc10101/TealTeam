# TealTeam documentation

Every document lives in a folder named for what you would open it for. Start
here. Two files sit at the top: this index and [ARCHITECTURE.md](ARCHITECTURE.md),
how the app is built. The rules for AI assistants are in
[../CLAUDE.md](../CLAUDE.md).

| Folder | What is in it |
| --- | --- |
| [`guides/`](guides/) | Step-by-step walk-throughs: a new season, a new form field, event setup, running it with Docker |
| [`plan/`](plan/) | What the project is doing: the open work, the simplify plan, the older spec |
| [`design/`](design/) | One design document per larger feature |
| [`event/`](event/) | The Docker reference for the event server |
| [`dev/`](dev/) | Working on the code: the fake-data dev server, the load test |
| [`reference/`](reference/) | Facts about the outside world (FIRST, TBA, timezones) that outlive any implementation |
| [`training/`](training/) | The 10-minute how-to-use-TealTeam talk for the team (PowerPoint, with speaker notes) |
| [`legacy/`](legacy/) | History, not a guide to the code: the implementation retired on 2026-08-26, the full action-item history, the refurbish plan, the retired Raspberry Pi setup |

## Find it fast

| I want to… | Open |
| --- | --- |
| Teach the team how to use the app | [training/TealTeam-How-To.pptx](training/TealTeam-How-To.pptx) |
| See what is still to do | [plan/ACTION_ITEMS.md](plan/ACTION_ITEMS.md) |
| Understand how the app is built | [ARCHITECTURE.md](ARCHITECTURE.md) |
| Write the form for a new season | [guides/NEW_SEASON.md](guides/NEW_SEASON.md) |
| Add or change one form field | [guides/NEW_FORM_FIELD.md](guides/NEW_FORM_FIELD.md) |
| Set up the laptop server and run an event | [guides/EVENT_SETUP.md](guides/EVENT_SETUP.md) |
| Look up a Docker command, or restore a backup | [event/DOCKER.md](event/DOCKER.md) |
| Know how a page, route or rule was meant to work | [plan/REBUILD_SPEC.md](plan/REBUILD_SPEC.md) |
| Find out why something was done | [legacy/ACTION_ITEMS_HISTORY.md](legacy/ACTION_ITEMS_HISTORY.md) |
| Click around on fake data | [dev/DEV_ENVIRONMENT.md](dev/DEV_ENVIRONMENT.md) (or with Docker: [guides/RUN_WITH_DOCKER.md](guides/RUN_WITH_DOCKER.md)) |
| Run TealTeam or the checks on my Windows or Linux computer, with Docker | [guides/RUN_WITH_DOCKER.md](guides/RUN_WITH_DOCKER.md) |
| Call the FIRST or TBA API | [reference/FRC_API_CALLS.md](reference/FRC_API_CALLS.md), then [reference/TBA_SCHEMA_FIX_SUMMARY.md](reference/TBA_SCHEMA_FIX_SUMMARY.md) |

## Walk-throughs — `guides/`

Each starts with a prompt to paste into an AI assistant, then numbered steps.

| Document | What it is |
| --- | --- |
| [NEW_SEASON.md](guides/NEW_SEASON.md) | January: decide what to record, write the season file, check it, try it, and what must not change mid-season |
| [NEW_FORM_FIELD.md](guides/NEW_FORM_FIELD.md) | One field added or changed after the season started, and what happens to saved forms |
| [EVENT_SETUP.md](guides/EVENT_SETUP.md) | The laptop server from zero to event-ready, and the event day itself |
| [RUN_WITH_DOCKER.md](guides/RUN_WITH_DOCKER.md) | The practice server and the checks in Docker on Windows or Linux, the same without Docker, and why the event server is Linux only |

## Plan of record — `plan/`

What the project is doing. Keep these current; if one is wrong, fix it.

| Document | What it is |
| --- | --- |
| **[ACTION_ITEMS.md](plan/ACTION_ITEMS.md)** | **The open work**: the first rehearsal, the hardware check, the 2026 form, the maintainer's decisions. The finished history is [legacy/ACTION_ITEMS_HISTORY.md](legacy/ACTION_ITEMS_HISTORY.md). |
| **[SIMPLIFY_PLAN.md](plan/SIMPLIFY_PLAN.md)** | **The plan that made TealTeam what it is now**: the requirements, the design, what was removed and why, and (in Results) what was built. Where any other document disagrees, this wins. |
| [REBUILD_SPEC.md](plan/REBUILD_SPEC.md) | The specification written before the simplification (parts about the Pi, the browser database and offline scouting are out of date): domain, full data model, complete route surface, business rules, upstream API behavior, front-end conventions, configuration, and §12 — the 13 defects not to repeat. Written so the app can be rebuilt from an empty directory. |
The spec is the *backward* record — what the app did and why. The refurbish plan
(now in [`legacy/`](legacy/REFURBISH_PLAN.md)) was the *forward* one; the simplify
plan replaced it and wins over both.

## Feature designs — `design/`

One document per larger feature.

| Document | What it is |
| --- | --- |
| [DATA_REVIEW.md](design/DATA_REVIEW.md) | Compare, Rankings by what scouts recorded, and Graph's right-hand axis: what they show and why, modelled on AdvantageScope. |

## Running an event — `event/`

The checklist is [guides/EVENT_SETUP.md](guides/EVENT_SETUP.md).

| Document | What it is |
| --- | --- |
| [DOCKER.md](event/DOCKER.md) | The two containers (the server and the event network), what they do to the laptop, the day-to-day commands, and restoring a backup (the Linux event laptop only). |

## Developing and testing — `dev/`

| Document | What it is |
| --- | --- |
| [DEV_ENVIRONMENT.md](dev/DEV_ENVIRONMENT.md) | `cargo run -- dev`: a throwaway server on fake data with every role, and the checks that hold the access and data-sharing rules to it. |
| [LOAD_TEST.md](dev/LOAD_TEST.md) | Thirty devices saving and syncing against a real server for two hours. |

## Reference — `reference/`

Facts about the world outside this repository. True regardless of what the code
looks like, and unlikely to need rewriting.

| Document | What it is |
| --- | --- |
| [FRC_API_CALLS.md](reference/FRC_API_CALLS.md) | FIRST and TBA endpoint catalog with payload examples |
| [TBA_SCHEMA_FIX_SUMMARY.md](reference/TBA_SCHEMA_FIX_SUMMARY.md) | TBA schema variance across seasons. **Read before writing a deserializer** |
| [TIMEZONE_HANDLING.md](reference/TIMEZONE_HANDLING.md) | Event timezone rules |

## Historical — `legacy/`

Descriptions of the implementations retired on 2026-08-26, the action-item
history, and the retired Raspberry Pi setup. Kept for the knowledge in them, not as a guide to the current code —
**nothing here describes what is in this repository now.** Every file carries a banner saying so and, where
one exists, a pointer to the live equivalent.

| Document | What it is |
| --- | --- |
| [DATA_POINTS.md](legacy/DATA_POINTS.md) | What was collected and what was derived |
| [TEAM_STATS_DISPLAY.md](legacy/TEAM_STATS_DISPLAY.md) | What the team page showed and why it mattered |
| [PREDICTIONS_REIMPLEMENTATION.md](legacy/PREDICTIONS_REIMPLEMENTATION.md) | The removed OPR/DPR prediction feature and its formulas |
| [MATCH_DETECTION.md](legacy/MATCH_DETECTION.md) | One surviving diagram of the match detection flow |
| [TEALTEAM_OVERVIEW_SOURCE.md](legacy/TEALTEAM_OVERVIEW_SOURCE.md) | Dense synthesis of the pre-rebuild documentation corpus |
| [ACTION_ITEMS_HISTORY.md](legacy/ACTION_ITEMS_HISTORY.md) | The full action-item list up to 2026-11-09: every item, its notes and test results, the decisions. History, not a to-do list |
| [SCOUTING_ASSISTANT.md](legacy/SCOUTING_ASSISTANT.md) | Design of a question box that answers from our data. Never built in this code |
| [REFURBISH_PLAN.md](legacy/REFURBISH_PLAN.md) | The plan before the simplification: offline-first client, season-driven schemas, sync design, chat. Replaced by [SIMPLIFY_PLAN.md](plan/SIMPLIFY_PLAN.md) on 2026-11-09 |
| [REFURBISH_NOTES.txt](legacy/REFURBISH_NOTES.txt) | The team's raw notes, verbatim, that the refurbish plan was worked up from |
| [pi/](legacy/pi/) | The Raspberry Pi server's guides and scripts, retired 2026-11-09 |

## Adding a document

Put it in the folder that matches what a reader would open it for, and give it a
row in that folder's table here (and in *Find it fast* if people will look for it
often). A document about the TBA API is `reference/` if it describes the API and
`plan/` or `design/` if it describes what we do about it.

When something stops being true, it moves to `legacy/` with a banner saying so
— it does not get quietly deleted, and it does not stay where a reader will
mistake it for current.

Before moving or renaming a document, `git grep` its file name: code comments,
deploy scripts, server error messages, `include_str!` and the event profile name
these paths. Never edit an applied migration to fix one: it changes the
migration's checksum.

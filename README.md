# TealTeam

The FRC scouting app of team 10101. Scouts record what each robot does in
each match on wired Chromebooks; the lead scout reviews the forms, hands out
robots and builds the pick list; the drive team reads the numbers on phones,
from a copy saved while the phone was plugged in. Official data comes from the
FIRST Events API and The Blue Alliance. One Linux laptop is the server,
running in Docker, on a wired network with no internet at the event.

Rust, axum, Askama templates, SQLite. Pages are made on the server and work
without JavaScript; a few small scripts add to them.

## Start here

| Document | What it is |
| --- | --- |
| [CLAUDE.md](CLAUDE.md) | The rules for an AI assistant working on this code (read by Claude Code at the start of every session) |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | How the app is built, in one short page |
| [docs/guides/NEW_SEASON.md](docs/guides/NEW_SEASON.md) | January: the new game's scouting form |
| [docs/guides/NEW_FORM_FIELD.md](docs/guides/NEW_FORM_FIELD.md) | Add or change one form field mid-season |
| [docs/guides/EVENT_SETUP.md](docs/guides/EVENT_SETUP.md) | The laptop server, from zero to event day |
| [docs/guides/RUN_WITH_DOCKER.md](docs/guides/RUN_WITH_DOCKER.md) | The practice server and the checks in Docker, on Windows or Linux |
| [docs/plan/ACTION_ITEMS.md](docs/plan/ACTION_ITEMS.md) | What is still to do |
| [docs/README.md](docs/README.md) | Every other document |

## Quick start

Install Rust with `rustup`; [rust-toolchain.toml](rust-toolchain.toml) picks
the version. Then:

```sh
cargo run -- dev          # a throwaway server on fake data: http://localhost:8080, every password "dev"
cargo run -- check-season # the season's scouting form, in plain words
./check.sh                # every check: formatting, lint, tests, build
./check.sh --browser      # the same, plus the browser tests (needs chromium, node 20+, sqlite3)
```

No Rust? With Docker on Windows, Mac or Linux:
`docker compose -f docker-compose.dev.yml up --build` for the practice server,
`docker compose -f docker-compose.dev.yml run --rm check --browser` for every
check. Steps: [docs/guides/RUN_WITH_DOCKER.md](docs/guides/RUN_WITH_DOCKER.md).

## Running an event

The event server runs in Docker on a Linux laptop:

```sh
cp docker.env.example docker.env      # set LAN_INTERFACE and the API keys
sudo docker compose up -d --build
```

The whole checklist is [docs/guides/EVENT_SETUP.md](docs/guides/EVENT_SETUP.md);
the Docker reference is [docs/event/DOCKER.md](docs/event/DOCKER.md). The
Docker setup has not yet been tried on the real event laptop: that rehearsal
is the first item in [docs/plan/ACTION_ITEMS.md](docs/plan/ACTION_ITEMS.md).

A plain release build is `cargo build --release --locked -p tt-web`, which
makes the single file `target/release/tt-web`.

Do not change the pinned Rust version casually: change `rust-toolchain.toml`
and CI together, then run `./check.sh`.

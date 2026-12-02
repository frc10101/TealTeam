# The check container: the pinned Rust toolchain plus chromium, node and
# sqlite3, so ./check.sh and ./check.sh --browser run the same on any computer
# with Docker, Windows and Mac too. Built and run by docker-compose.dev.yml,
# which mounts the code at /src: nothing of the code is copied in here.
# Directions: docs/guides/RUN_WITH_DOCKER.md
#
# Building it, and the first check, download things (at home or at the shop).
# After that it runs without the internet. It is never part of the event setup.

# Node 22 (the browser tests need 20 or newer), taken from the official image.
FROM node:22-bookworm-slim AS node

FROM rust:1-bookworm

# chromium and sqlite3 for the browser tests
# (crates/tt-web/tests/browser/run-all.sh); a font so pages have text.
RUN apt-get update \
    && apt-get install -y --no-install-recommends chromium sqlite3 fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/*

COPY --from=node /usr/local/bin/node /usr/local/bin/node

# The tests start "chromium" by name. In a container it needs --no-sandbox
# (the container is the sandbox, and Docker blocks the one Chromium makes)
# and --disable-dev-shm-usage (Docker's shared memory is too small for it).
# This wrapper is earlier on PATH than /usr/bin/chromium and adds both.
RUN printf '#!/bin/sh\nexec /usr/bin/chromium --no-sandbox --disable-dev-shm-usage "$@"\n' \
        > /usr/local/bin/chromium \
    && chmod 0755 /usr/local/bin/chromium

# The pinned compiler with rustfmt and clippy (rust-toolchain.toml), so the
# first check does not download it. Same step as the root Dockerfile.
WORKDIR /toolchain
COPY rust-toolchain.toml ./
RUN rustup show active-toolchain || rustup toolchain install

WORKDIR /src

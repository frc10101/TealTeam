# TealTeam in a container: the same tt-web a Pi runs (deploy/build-release.sh),
# offline client included, plus tt-ops. For a team without a Pi set up the
# TealTeam way: any Linux, Mac or Windows machine with Docker serves the event.
#
#   docker compose up -d --build        (docs/event/DOCKER.md)
#
# Builds for the machine it runs on: on a Pi 5 it builds arm64, on a laptop
# amd64. The first build compiles everything, about 10 minutes on a laptop.

# ── Build ───────────────────────────────────────────────────────────────────
FROM rust:1-bookworm AS build

# clang: sqlite-wasm-rs builds SQLite's C for the wasm32 client with it.
RUN apt-get update \
    && apt-get install -y --no-install-recommends clang \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
# rust-toolchain.toml first, so the pinned compiler and the wasm32 target are
# a layer of their own and survive source changes.
COPY rust-toolchain.toml ./
RUN rustup show active-toolchain || rustup toolchain install

# wasm-bindgen's CLI at the version deploy/build-client.sh pins; it finds it
# on the PATH and skips its own install.
RUN cargo install wasm-bindgen-cli --version 0.2.127 --locked

COPY . .
# The cache mounts keep the registry and target/ between builds, so a source
# change rebuilds in a minute or two, not ten. target/ is in the cache, so the
# binaries are copied out in the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    deploy/build-client.sh \
    && cargo build --release --locked -p tt-web -p tt-ops \
    && grep -qaF 'client/tt_client_bg.wasm' target/release/tt-web \
    && mkdir -p /out \
    && cp target/release/tt-web target/release/tt-ops /out/

# ── Run ─────────────────────────────────────────────────────────────────────
FROM debian:bookworm-slim

# curl for the health check; ca-certificates for the FTC/FIRST/TBA APIs when
# the machine has internet. Everything else is in the binary.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin tealteam \
    && install -d -o tealteam -g tealteam -m 0750 /data

COPY --from=build /out/tt-web /out/tt-ops /usr/local/bin/

# The database, its backups and the HTTPS certificate authority all live in
# /data (backups/ and tls/ beside the database, made by the server). Keep it
# on a volume: losing it loses the event's scouting.
ENV DATABASE_URL=sqlite:///data/tealteam.db \
    PORT=8080 \
    TLS_PORT=8443 \
    TEALTEAM_ENV=prod

USER tealteam
WORKDIR /data
VOLUME /data
EXPOSE 8080 8443

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD curl -fsS http://127.0.0.1:${PORT}/health || exit 1

ENTRYPOINT ["tt-web"]
CMD ["serve"]

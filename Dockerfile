# TealTeam in a container: the event server on any Linux machine with Docker.
#
#   docker compose up -d --build        (docs/guides/EVENT_SETUP.md)
#
# Builds for the machine it runs on. The first build compiles everything,
# about 10 minutes on a laptop.

# ── Build ───────────────────────────────────────────────────────────────────
FROM rust:1-bookworm AS build

WORKDIR /src
# rust-toolchain.toml first, so the pinned compiler is a layer of its own and
# survives source changes.
COPY rust-toolchain.toml ./
RUN rustup show active-toolchain || rustup toolchain install

COPY . .
# The cache mounts keep the registry and target/ between builds, so a source
# change rebuilds in a minute or two, not ten. target/ is in the cache, so the
# binary is copied out in the same step.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p tt-web \
    && mkdir -p /out \
    && cp target/release/tt-web /out/

# ── Run ─────────────────────────────────────────────────────────────────────
FROM debian:bookworm-slim

# curl for the health check; ca-certificates for the FIRST and TBA APIs when
# the machine has internet. Everything else is in the binary.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin tealteam \
    && install -d -o tealteam -g tealteam -m 0750 /data

COPY --from=build /out/tt-web /usr/local/bin/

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

# Build from the repository root with docker compose build agent-sandbox.
# The manager launches workers from this same immutable image ID.
FROM rust:1.94-slim-bookworm AS rust-builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/build/target,sharing=locked \
    touch crates/bore-agent/src/lib.rs crates/bore-host/src/main.rs crates/bore-manager/src/main.rs && \
    cargo build --locked --release -p bore-manager -p bore-host && \
    cp target/release/bore-manager target/release/bore-host /usr/local/bin/

FROM python:3.14.11-slim-bookworm@sha256:4d84f2ac464feeb211ba2fdc3e8766446938404b01ab71b16171404119d20b85 AS hermes
RUN --mount=type=bind,source=projects/agent-sandbox/install-hermes.sh,target=/tmp/install-hermes.sh \
    --mount=type=cache,target=/root/.cache/uv,sharing=locked \
    UV_CACHE_DIR=/root/.cache/uv sh /tmp/install-hermes.sh

FROM node:24.24.0-bookworm-slim AS sandbox
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    git jq ripgrep pandoc vim-tiny tree zip unzip curl ca-certificates sudo \
    libssl3 libsqlite3-0 libgdbm6 libreadline8 libffi8 libuuid1 libatomic1 \
    python3 python3-pip python3-numpy python3-pandas python3-openpyxl \
    python3-lxml python3-defusedxml python3-scipy python3-matplotlib \
    && rm -rf /var/lib/apt/lists/*
RUN python3 -m pip install --break-system-packages --no-cache-dir \
    python-docx xlrd odfpy pyxlsb xlsxwriter
RUN curl -fsSL https://code-server.dev/install.sh -o /tmp/install.sh \
    && sh /tmp/install.sh && rm /tmp/install.sh
RUN --mount=type=bind,source=projects/agent-sandbox/setup-user.sh,target=/tmp/setup-user.sh \
    sh /tmp/setup-user.sh
COPY --chown=bore:bore projects/agent-sandbox/settings.json /home/user/.local/share/code-server/User/settings.json

# Keep the system Python and its document tools available to user projects.
# The agent has its own interpreter and immutable site-packages.
COPY --from=hermes /usr/local/bin/python3.14 /usr/local/bin/
COPY --from=hermes /usr/local/lib/libpython3.14.so.1.0 /usr/local/lib/
COPY --from=hermes /usr/local/lib/python3.14 /usr/local/lib/python3.14
COPY --from=hermes /opt/hermes /opt/hermes
COPY projects/hermes-runtime /opt/bore/hermes-runtime

WORKDIR /opt/bore
COPY --from=rust-builder /usr/local/bin/bore-manager /usr/local/bin/bore-host /usr/local/bin/
EXPOSE 8091
CMD ["bore-manager"]

# Build from the repository root with docker compose build agent-sandbox.
# The manager launches workers from this same immutable image ID.
FROM rust:1.94-slim-bookworm AS rust-builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/build/target,sharing=locked \
    cargo build --locked --release -p bore-manager -p bore-host && \
    cp target/release/bore-manager target/release/bore-host /usr/local/bin/

FROM node:24.24.0-bookworm-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    git jq ripgrep pandoc vim-tiny tree zip unzip curl ca-certificates \
    python3 python3-pip python3-numpy python3-pandas python3-openpyxl \
    python3-lxml python3-defusedxml python3-scipy python3-matplotlib \
    && rm -rf /var/lib/apt/lists/*
RUN python3 -m pip install --break-system-packages --no-cache-dir \
    python-docx xlrd odfpy pyxlsb xlsxwriter
RUN curl -fsSL https://code-server.dev/install.sh -o /tmp/install.sh \
    && sh /tmp/install.sh && rm /tmp/install.sh
COPY --chown=node:node projects/agent-sandbox/settings.json /home/node/.local/share/code-server/User/settings.json

# Docker initializes the named home volume with this directory's ownership.
WORKDIR /opt/bore
RUN mkdir -p /workspace && chown 1000:1000 /workspace
COPY --from=rust-builder /usr/local/bin/bore-manager /usr/local/bin/bore-host /usr/local/bin/
EXPOSE 8091
CMD ["bore-manager"]

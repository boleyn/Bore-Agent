ARG NODE_IMAGE=docker.1ms.run/library/node:24.24.0-alpine
FROM ${NODE_IMAGE} AS base
WORKDIR /app
ARG APK_MIRROR=mirrors.aliyun.com
RUN ALPINE_VERSION="$(cut -d. -f1,2 /etc/alpine-release)" \
  && printf "https://%s/alpine/v%s/main\nhttps://%s/alpine/v%s/community\n" \
    "${APK_MIRROR}" "${ALPINE_VERSION}" "${APK_MIRROR}" "${ALPINE_VERSION}" > /etc/apk/repositories \
  && apk add --no-cache \
    libc6-compat \
    bash \
    make \
    g++ \
    linux-headers \
    tini \
    shadow \
    util-linux
ARG NPM_REGISTRY=https://registry.npmmirror.com
ENV NPM_REGISTRY=${NPM_REGISTRY}
ENV NPM_CONFIG_REGISTRY=${NPM_REGISTRY}
ENV NPM_CONFIG_NODEDIR=/usr/local
# Pin the build tools used by native dependencies.
RUN if [ -n "${NPM_REGISTRY}" ]; then npm config set registry "${NPM_REGISTRY}"; fi \
  && npm install -g bun@1.3.10 node-gyp@10.3.1

FROM rust:1.94-alpine AS server-builder
RUN apk add --no-cache build-base
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/build/target,sharing=locked \
    touch crates/bore-agent/src/lib.rs crates/bore-server/src/main.rs && cargo build --locked --profile server -p bore-server && \
    cp target/server/bore-server /usr/local/bin/

FROM base AS deps
ARG NPM_REGISTRY=https://registry.npmmirror.com
COPY package.json bun.lock ./
COPY patches ./patches
RUN apk add --no-cache python3 \
  && if [ -n "${NPM_REGISTRY}" ]; then npm config set registry "${NPM_REGISTRY}"; fi \
  && bun install --frozen-lockfile

FROM base AS builder
ENV NODE_ENV=production
COPY --from=deps /app/node_modules ./node_modules
COPY public ./public
COPY src ./src
COPY crates/bore-agent/src/disclosure.json ./crates/bore-agent/src/disclosure.json
COPY scripts ./scripts
COPY package.json tsconfig.json next.config.js postcss.config.js tailwind.config.js ./
RUN --mount=type=cache,target=/app/.next/cache,sharing=locked bun run build

FROM base AS runner
ENV NODE_ENV=production
ENV PORT=3000
ENV AGENT_SANDBOX_S3_ENABLED=true
ENV AGENT_SANDBOX_S3_PREFIX=agent_sandbox_workspaces
COPY --from=builder /app/package.json ./package.json
COPY --from=builder /app/node_modules ./node_modules
COPY --from=builder /app/.next ./.next
COPY --from=builder /app/dist ./dist
COPY --from=server-builder /usr/local/bin/bore-server /usr/local/bin/
COPY data/project-templates ./data/project-templates
COPY config ./config
COPY --from=builder /app/public ./public
COPY --from=builder /app/next.config.js ./next.config.js
COPY skills ./skills

RUN mkdir -p /app/.aistudio/sandboxes /app/.aistudio/projects \
  && chmod -R 775 /app/.aistudio

EXPOSE 3000
ENTRYPOINT ["/sbin/tini", "--"]
CMD ["bore-server", "serve"]

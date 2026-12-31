# syntax=docker/dockerfile:1@sha256:4edf897a3ffa55b89f906fc8cc78afdb3f1834cc9c7083565e611a8a7d5fe99e

ARG NODE_IMAGE=node:24.21.0-bookworm@sha256:3d27e5c11e5786e309ec3e03f93ae536eb36e6e5eb3714d5eb3300a36157add0
ARG RUST_IMAGE=rust:bookworm@sha256:114c7a4425406451c2866b6aafe69fe29b1b298832db1277d411ac73c82d04d6
ARG RUNTIME_IMAGE=debian:bookworm-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc
ARG PRODUCT_STAGE=source

FROM ${NODE_IMAGE} AS web-builder
WORKDIR /workspace/talos

RUN corepack enable && corepack prepare pnpm@9.14.4 --activate

COPY talos/talos-app ./talos-app
COPY talos/sdk/typescript ./sdk/typescript
RUN pnpm --dir talos-app install --frozen-lockfile
RUN pnpm --dir talos-app --filter talos-web build

FROM ${RUST_IMAGE} AS rust-builder
ARG TARGETPLATFORM
WORKDIR /workspace

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libsqlite3-dev \
    libssl-dev \
    pkg-config \
  && rm -rf /var/lib/apt/lists/*

COPY talos/talos-rs ./talos/talos-rs
COPY talos/sdk/rust ./talos/sdk/rust
COPY talos/conf/migrations ./talos/conf/migrations

RUN --mount=type=cache,id=talos-connections-target-${TARGETPLATFORM},target=/workspace/talos/talos-rs/target \
    --mount=type=cache,id=talos-connections-cargo-registry,target=/usr/local/cargo/registry \
    cargo build --locked --manifest-path talos/talos-rs/Cargo.toml \
      -p talos-connections-bin --bin talos-connections --release \
    && mkdir -p /artifacts \
    && cp talos/talos-rs/target/release/talos-connections /artifacts/

FROM rust-builder AS source
COPY --from=web-builder /workspace/talos/talos-app/web/dist/ /artifacts/webui/

FROM scratch AS packaged
COPY talos/.release-product/bin/talos-connections /artifacts/
COPY talos/.release-product/webui/ /artifacts/webui/

FROM ${PRODUCT_STAGE} AS product

FROM ${RUNTIME_IMAGE} AS runtime

ARG VERSION=dev
ARG REVISION=unknown

LABEL org.opencontainers.image.title="Talos Connections" \
      org.opencontainers.image.description="Talos cloud connection plane and Relay server" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.source="https://github.com/apilots/talos" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}"

RUN apt-get update \
  && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    libsqlite3-0 \
    libssl3 \
    tini \
  && rm -rf /var/lib/apt/lists/* \
  && groupadd --gid 10001 talos \
  && useradd --uid 10001 --gid talos --create-home --shell /bin/bash talos \
  && install -d -o talos -g talos /home/talos/.talos /opt/talos/bin /opt/talos/conf /opt/talos/webui /usr/share/licenses/talos

COPY --chmod=755 --from=product /artifacts/talos-connections /opt/talos/bin/
COPY --from=product /artifacts/webui/ /opt/talos/webui/
COPY talos/conf/talos-connections.yaml /opt/talos/conf/
COPY talos/LICENSE talos/NOTICE talos/THIRD_PARTY_NOTICES /usr/share/licenses/talos/

RUN test -s /usr/share/licenses/talos/LICENSE \
  && test -s /usr/share/licenses/talos/NOTICE \
  && test -s /usr/share/licenses/talos/THIRD_PARTY_NOTICES \
  && /opt/talos/bin/talos-connections --version

ENV HOME=/home/talos \
    LANG=en_US.UTF-8 \
    SHELL=/bin/bash \
    TALOS_RESOURCE_DIR=/opt/talos \
    PATH=/opt/talos/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

USER talos
WORKDIR /home/talos

EXPOSE 8080
VOLUME ["/home/talos/.talos"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD response="$(curl -fsS http://127.0.0.1:8080/health)" \
    && echo "$response" | grep -q '"service":"talos-connections"' \
    && echo "$response" | grep -q '"auth_enabled":true' || exit 1

ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["/opt/talos/bin/talos-connections"]

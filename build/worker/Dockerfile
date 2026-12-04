# syntax=docker/dockerfile:1@sha256:4edf897a3ffa55b89f906fc8cc78afdb3f1834cc9c7083565e611a8a7d5fe99e

ARG RUST_IMAGE=rust:bookworm@sha256:114c7a4425406451c2866b6aafe69fe29b1b298832db1277d411ac73c82d04d6
ARG RUNTIME_IMAGE=ghcr.io/apilots/talos-sandbox-base:runtime-v0.1.2@sha256:5dce61d0e5bd6423d3cf67e1a8f1aa7eca0ec168e66d6d0886622f2951bc9db9
ARG PRODUCT_STAGE=source

FROM ${RUST_IMAGE} AS rust-builder
WORKDIR /workspace
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libsqlite3-dev libssl-dev pkg-config protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*
COPY talos/talos-rs ./talos/talos-rs
COPY talos/deploy/docker/talos-worker/chromium-seccomp.json ./talos/deploy/docker/talos-worker/chromium-seccomp.json
ARG TARGETPLATFORM
RUN --mount=type=cache,id=talos-worker-target-${TARGETPLATFORM},target=/workspace/talos/talos-rs/target \
    --mount=type=cache,id=talos-worker-cargo-registry,target=/usr/local/cargo/registry \
    cargo build --locked --manifest-path talos/talos-rs/Cargo.toml \
    -p talos-worker-bin -p talos-linux-sandbox --release \
    && mkdir -p /artifacts \
    && cp talos/talos-rs/target/release/talos-worker talos/talos-rs/target/release/talos-linux-sandbox-launcher /artifacts/

FROM rust-builder AS source

FROM scratch AS packaged
COPY talos/.release-product/bin/talos-worker talos/.release-product/bin/talos-linux-sandbox-launcher /artifacts/

FROM ${PRODUCT_STAGE} AS product

FROM ${RUNTIME_IMAGE} AS runtime
ARG VERSION=dev
ARG REVISION=unknown
LABEL org.opencontainers.image.title="Talos Worker" \
      org.opencontainers.image.description="User-owned Talos execution Worker" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.source="https://github.com/apilots/talos" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}"
COPY talos/talos-rs/crates/action/browser/resources/browser_driver.py /opt/talos/browser/browser_driver.py
COPY --chmod=755 --from=product /artifacts/talos-worker /artifacts/talos-linux-sandbox-launcher /opt/talos/bin/
COPY talos/conf/talos-prod.yaml /opt/talos/conf/talos.yaml
COPY talos/build/worker/runner.yaml /tmp/talos-worker-runner.yaml
# Package a complete shared schema with Docker-specific runner defaults.
# Startup Upgrade uses this YAML; no image marker selects the transport.
RUN python3 - <<'PYTHON'
from pathlib import Path
config = Path("/opt/talos/conf/talos.yaml")
runner = Path("/tmp/talos-worker-runner.yaml")
source = config.read_text()
marker = "  runner: null\n"
if source.count(marker) != 1:
    raise SystemExit("Expected one runner default in the shared template")
config.write_text(source.replace(marker, runner.read_text()))
runner.unlink()
PYTHON
COPY talos/LICENSE talos/NOTICE talos/THIRD_PARTY_NOTICES /usr/share/licenses/talos/
RUN /opt/talos/bin/talos-worker --version \
    && test -s /usr/share/licenses/talos/LICENSE \
    && test -s /usr/share/licenses/talos/NOTICE \
    && test -s /usr/share/licenses/talos/THIRD_PARTY_NOTICES \
    && /opt/talos/bin/talos-linux-sandbox-launcher --probe-seccomp
ENV HOME=/home/talos \
    LANG=en_US.UTF-8 \
    SHELL=/bin/bash \
    TALOS_RESOURCE_DIR=/opt/talos \
    TALOS_WORKER_PACKAGING=official-container \
    PATH=/opt/talos/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
USER talos
RUN rg --version
WORKDIR /home/talos
VOLUME ["/home/talos/.talos"]
# Docker defaults to Worker-initiated gRPC Connect; no inbound port is published.
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["/opt/talos/bin/talos-worker"]

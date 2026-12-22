# syntax=docker/dockerfile:1@sha256:4edf897a3ffa55b89f906fc8cc78afdb3f1834cc9c7083565e611a8a7d5fe99e

ARG RUNTIME_IMAGE=ubuntu:24.04@sha256:68ee22004a9109b44973313b02ff7b1de250f1de0f5ecb628d73f579aaff33ac
ARG BROWSER_SUPPLIER_IMAGE=node:24-bookworm-slim@sha256:a5f4366e834695d5f363b920c104953a535d3a9864d1bdf74566a0ebe01daee5

FROM ${RUNTIME_IMAGE} AS preview-download
COPY talos/.github/scripts/preview-office.lock /tmp/preview-office.lock
COPY talos/.github/scripts/preview-system-packages.txt /tmp/preview-system-packages.txt
RUN mkdir -p /preview-apt/archives /preview-apt/lists \
    && cp /etc/apt/sources.list.d/ubuntu.sources /preview-apt/ubuntu.sources \
    && apt-get -o Dir::State::lists=/preview-apt/lists update --error-on=any \
    && bash -c 'mapfile -t lock < /tmp/preview-office.lock; mapfile -t packages < /tmp/preview-system-packages.txt; \
         apt-get -o Dir::State::lists=/preview-apt/lists -o Dir::Cache::archives=/preview-apt/archives \
           install -y --download-only --no-install-recommends "${lock[@]:1}" "${packages[@]}"' \
    && cp /tmp/preview-office.lock /tmp/preview-system-packages.txt /preview-apt/ \
    && rm -rf /preview-apt/archives/partial /preview-apt/archives/lock \
              /preview-apt/lists/partial /preview-apt/lists/lock \
    && chmod -R a+rX /preview-apt

FROM scratch AS preview-apt
LABEL org.opencontainers.image.source="https://github.com/apilots/talos"
COPY --from=preview-download /preview-apt/ /preview-apt/

FROM ${BROWSER_SUPPLIER_IMAGE} AS browser-supplier
COPY talos/build/container/prepare-browser.sh /build/container/prepare-browser.sh
RUN bash /build/container/prepare-browser.sh
COPY talos/talos-app/shared/app-icons /talos-app/shared/app-icons
COPY talos/talos-app/shared/browser-home /talos-app/shared/browser-home
RUN node /talos-app/shared/app-icons/generate.mjs /opt/talos/browser/desktop

FROM ${BROWSER_SUPPLIER_IMAGE} AS official-mcps
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates && rm -rf /var/lib/apt/lists/*
COPY talos/build/plugins /build/plugins
RUN node /build/plugins/snapshot.mjs /snapshot

FROM ${RUNTIME_IMAGE} AS runtime
LABEL org.opencontainers.image.source="https://github.com/apilots/talos"
LABEL org.opencontainers.image.description="Talos Server and Worker runtime dependencies"

COPY --from=browser-supplier /opt/talos/browser /opt/talos/browser
COPY --from=official-mcps /snapshot /opt/talos/plugins/apilots-mcps
COPY talos/build/runtime/browser /opt/talos/browser
COPY talos/talos-rs/crates/action/browser/resources/browser_driver.py /opt/talos/browser/browser_driver.py
COPY talos/build/container/install-runtime.sh /build/container/install-runtime.sh
RUN --mount=type=bind,from=preview-download,source=/preview-apt,target=/preview-apt,rw \
    --mount=type=bind,from=preview-download,source=/tmp/preview-office.lock,target=/tmp/preview-office.lock \
    bash /build/container/install-runtime.sh && rm -rf /build/container

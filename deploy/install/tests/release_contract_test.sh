#!/usr/bin/env bash
set -euo pipefail

TEST_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${TEST_DIR}/../../.." && pwd)"
TEST_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/talos-release-contract.XXXXXX")"

cleanup() {
  rm -rf "${TEST_ROOT}"
}
trap cleanup EXIT

if PRODUCT_DIR="${TEST_ROOT}/products" \
  TUI_PACKAGE_VERSION="0.0.0-version-mismatch" \
  "${REPO_ROOT}/build.sh" tui >"${TEST_ROOT}/build.log" 2>&1; then
  echo "Mismatched TUI package and binary versions should fail" >&2
  exit 1
fi

grep -Fq "does not match Talos binary version" "${TEST_ROOT}/build.log" || {
  cat "${TEST_ROOT}/build.log" >&2
  echo "Version mismatch did not return the expected error" >&2
  exit 1
}

if PRODUCT_DIR="${TEST_ROOT}/products" CONNECTIONS_PACKAGE_VERSION=invalid \
  "${REPO_ROOT}/build.sh" connections >"${TEST_ROOT}/build.log" 2>&1; then
  echo "Mismatched Connections package and binary versions should fail" >&2
  exit 1
fi
grep -Fq "does not match Talos binary version" "${TEST_ROOT}/build.log"

# Ensure a repeated native build takes only the selected binary and fresh resources.
mkdir -p "${TEST_ROOT}/bin" "${TEST_ROOT}/target/release" "${TEST_ROOT}/web-dist"
printf '<!doctype html><html><body>Talos</body></html>\n' >"${TEST_ROOT}/web-dist/index.html"
for product in tui connections; do
  mkdir -p "${TEST_ROOT}/products/${product}/bin"
  touch "${TEST_ROOT}/products/${product}/bin/stale" "${TEST_ROOT}/products/${product}/stale.tar.gz"
done
cat >"${TEST_ROOT}/bin/cargo" <<'EOF'
#!/bin/sh
set -eu
case "$*" in
  *" -p talos-connections-bin --bin talos-connections --release") binary=talos-connections ;;
  *" -p talos-tui --bin talos --features acp --release") binary=talos ;;
  *" --bin talos-linux-sandbox-launcher --release") binary=talos-linux-sandbox-launcher ;;
  *) echo "Unexpected native build: $*" >&2; exit 1 ;;
esac
printf '%s\n' "${binary}" >"${CARGO_TARGET_DIR}/release/${binary}"
EOF
chmod 755 "${TEST_ROOT}/bin/cargo"
cat >"${TEST_ROOT}/bin/pnpm" <<'EOF'
#!/bin/sh
set -eu
case "$*" in
  --version) exit 0 ;;
  *" --filter talos-web build") exit 0 ;;
  *" --filter talos-desktop package:mac"|*" --filter talos-desktop package:linux")
    test "${TALOS_DESKTOP_APP_SERVER_FEATURES:-}" = acp || {
      echo "Missing Desktop ACP features: $*" >&2
      exit 1
    }
    mkdir -p "${TALOS_DESKTOP_PACKAGE_DIR}"
    ;;
  *) echo "Unexpected frontend build: $*" >&2; exit 1 ;;
esac
EOF
chmod 755 "${TEST_ROOT}/bin/pnpm"
for product in tui connections; do
  PROFILE=release PRODUCT_DIR="${TEST_ROOT}/products" CARGO_TARGET_DIR="${TEST_ROOT}/target" \
    TALOS_WEB_DIST_DIR="${TEST_ROOT}/web-dist" \
    PATH="${TEST_ROOT}/bin:${PATH}" "${REPO_ROOT}/build.sh" "${product}"
done
for product in tui connections; do
  PRODUCT_DIR="${TEST_ROOT}/products" "${REPO_ROOT}/build/scripts/verify-release-artifacts.sh" "${product}"
  [[ ! -e "${TEST_ROOT}/products/${product}/bin/stale" ]]
  [[ ! -e "${TEST_ROOT}/products/${product}/stale.tar.gz" ]]
done
[[ ! -e "${TEST_ROOT}/products/connections/bin/talos" ]]
[[ ! -e "${TEST_ROOT}/products/connections/bin/talos-linux-sandbox-launcher" ]]
[[ -s "${TEST_ROOT}/products/connections/conf/talos-connections.yaml" ]]
[[ ! -e "${TEST_ROOT}/products/connections/conf/migrations" ]]
[[ ! -e "${TEST_ROOT}/products/tui/bin/talos-connections" ]]

# Both Desktop packages must enable ACP for the embedded app-server.
for product in desktop-mac desktop-linux; do
  PROFILE=release PRODUCT_DIR="${TEST_ROOT}/desktop-products" TALOS_DESKTOP_APP_SERVER_FEATURES="" \
    PATH="${TEST_ROOT}/bin:${PATH}" "${REPO_ROOT}/build.sh" "${product}"
done

assets_dir="${TEST_ROOT}/release-assets"
bundle_dir="${TEST_ROOT}/bundle"
mkdir -p "${assets_dir}" "${bundle_dir}/bin" \
  "${bundle_dir}/conf/migrations/sqlite" "${bundle_dir}/webui"
cat >"${bundle_dir}/bin/talos" <<'EOF'
#!/bin/sh
test -f "${TALOS_RESOURCE_DIR:?}/conf/talos.yaml" || exit 1
printf 'talos 1.2.3\n'
EOF
chmod 755 "${bundle_dir}/bin/talos"
printf 'gateway:\n  auth: false\n' >"${bundle_dir}/conf/talos.yaml"
printf 'SELECT 1;\n' >"${bundle_dir}/conf/migrations/sqlite/001_init.sql"
printf '<!doctype html><html><body>Talos</body></html>\n' >"${bundle_dir}/webui/index.html"
for target in linux-amd64 linux-arm64 macos-arm64; do
  tar -czf "${assets_dir}/Talos-TUI-1.2.3-${target}.tar.gz" -C "${bundle_dir}" bin conf
done

connections_bundle_dir="${TEST_ROOT}/connections-bundle"
mkdir -p "${connections_bundle_dir}/bin" "${connections_bundle_dir}/conf" "${connections_bundle_dir}/webui"
cat >"${connections_bundle_dir}/bin/talos-connections" <<'EOF'
#!/bin/sh
test -f "${TALOS_RESOURCE_DIR:?}/conf/talos-connections.yaml" || exit 1
printf 'talos-connections 1.2.3\n'
EOF
chmod 755 "${connections_bundle_dir}/bin/talos-connections"
cp "${REPO_ROOT}/conf/talos-connections.yaml" "${connections_bundle_dir}/conf/"
cp "${REPO_ROOT}/conf/talos-connections.yaml" "${bundle_dir}/conf/"
cp "${bundle_dir}/webui/index.html" "${connections_bundle_dir}/webui/index.html"
for target in linux-amd64 linux-arm64 macos-arm64; do
  tar -czf "${assets_dir}/Talos-Connections-1.2.3-${target}.tar.gz" -C "${connections_bundle_dir}" bin conf webui
done

rm -f "${bundle_dir}/bin/talos"
cat >"${bundle_dir}/bin/talos-server" <<'EOF'
#!/bin/sh
test -f "${TALOS_RESOURCE_DIR:?}/conf/talos.yaml" || exit 1
printf 'talos-server 1.2.3\n'
EOF
chmod 755 "${bundle_dir}/bin/talos-server"
for target in linux-amd64 linux-arm64; do
  cp "${bundle_dir}/bin/talos-server" "${bundle_dir}/bin/talos-connections"
  cp "${bundle_dir}/bin/talos-server" "${bundle_dir}/bin/talos-linux-sandbox-launcher"
  tar -czf "${assets_dir}/Talos-Server-1.2.3-${target}.tar.gz" -C "${bundle_dir}" bin conf webui
done

(
  cd "${assets_dir}"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum ./*.tar.gz >checksums.txt
  else
    shasum -a 256 ./*.tar.gz >checksums.txt
  fi
)
cat >"${assets_dir}/install.sh" <<'EOF'
#!/bin/sh
set -eu
case "${2:-}" in
  --package)
    printf 'local attempt\n' >>"${RELEASE_TEST_LOCAL_CALLS}"
    if [ "${RELEASE_TEST_MODE}" != current ]; then
      printf 'simulated unsupported or broken local installation\n' >&2
      exit 73
    fi
    ;;
esac
exec "${RELEASE_TEST_INSTALLER}" "$@"
EOF
chmod 755 "${assets_dir}/install.sh"

for mode in current broken; do
  output="${TEST_ROOT}/${mode}.log"
  local_calls="${TEST_ROOT}/${mode}-local-calls"
  if RELEASE_TEST_MODE="${mode}" \
    RELEASE_TEST_INSTALLER="${REPO_ROOT}/deploy/install/install.sh" \
    RELEASE_TEST_LOCAL_CALLS="${local_calls}" \
    "${TEST_DIR}/release_assets_test.sh" "${assets_dir}" 1.2.3 >"${output}" 2>&1; then
    [[ "${mode}" != broken ]] || {
      echo "An advertised but failing local installer must fail release validation" >&2
      exit 1
    }
  else
    [[ "${mode}" == broken ]] || { cat "${output}" >&2; exit 1; }
    grep -Fq 'simulated unsupported or broken local installation' "${output}"
  fi
  if [[ "${mode}" == current ]]; then
    [[ "$(wc -l <"${local_calls}" | tr -d ' ')" == 2 ]] || {
      echo "Current installers must complete both local installation attempts" >&2
      exit 1
    }
  fi
done

rm "${assets_dir}/Talos-Connections-1.2.3-linux-arm64.tar.gz"
if RELEASE_TEST_MODE=current RELEASE_TEST_INSTALLER="${REPO_ROOT}/deploy/install/install.sh" \
   "${TEST_DIR}/release_assets_test.sh" "${assets_dir}" 1.2.3 >"${TEST_ROOT}/missing.log" 2>&1; then
  echo "A missing Connections target should block release" >&2
  exit 1
fi
grep -Fq "missing Talos-Connections-1.2.3-linux-arm64.tar.gz" "${TEST_ROOT}/missing.log"
echo "Talos release contract tests passed."

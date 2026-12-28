#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="${SCRIPT_DIR}"
RUST_DIR="${REPO_ROOT}/talos-rs"
BUILD_ASSET_DIR="${REPO_ROOT}/build"
CONF_DIR="${REPO_ROOT}/conf"
TARGET="${1:-all}"
PROFILE="${PROFILE:-dev}"
PRODUCT_DIR="${PRODUCT_DIR:-${REPO_ROOT}/dist/products/${PROFILE}}"

usage() {
  cat <<'EOF'
Usage: ./build.sh [all|server|server-bin|tui|connections|webui|desktop|desktop-mac|desktop-linux]

Targets:
  all      Build deployable server+WebUI, TUI, Connections, and packaged Desktop products.
  server   Build a deployable server+WebUI tarball, and optionally a Docker image.
  server-bin  Build the Talos server and connections binaries.
  tui      Build the terminal UI bundle.
  connections  Build the standalone Talos Connections bundle.
  webui    Build the browser WebUI bundle.
  desktop      Build the unpackaged Electron Desktop shell for local debug.
  desktop-mac    Build the macOS Desktop DMG package.
  desktop-linux  Build the Linux Desktop AppImage and Debian package for the host (amd64 or arm64).

Environment:
  PROFILE=release  Build Rust targets in release mode.
  PRODUCT_DIR=path  Override unified product output directory.
  SERVER_IMAGE=1  Build the Talos server Docker image from source after packaging.
  SERVER_IMAGE_NAME=name  Docker image name. Defaults to talos-server.
  SERVER_IMAGE_TAGS="tag1 tag2"  Docker image tags. Defaults to the workspace version.
  SERVER_IMAGE_PLATFORMS=linux/amd64,linux/arm64  Optional buildx platforms.
  SERVER_IMAGE_PUSH=1  Push image instead of loading it into the local Docker daemon.
  DOCKER_BUILD_CONTEXT=path  Build context containing the talos/ repository. Defaults to its parent.
EOF
}

require_rust() {
  if command -v rustc >/dev/null 2>&1; then
    rustc --version
    return
  fi
  echo "Rust is not installed. Installing Rust..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
  # shellcheck disable=SC1090
  source "${HOME}/.cargo/env"
}

require_pnpm() {
  if command -v pnpm >/dev/null 2>&1; then
    pnpm --version
    return
  fi
  echo "pnpm is required to build WebUI/Desktop." >&2
  exit 1
}

require_docker() {
  command -v docker >/dev/null 2>&1 || {
    echo "docker is required to build the server image." >&2
    exit 1
  }
  docker buildx version >/dev/null 2>&1 || {
    echo "docker buildx is required to build the server image." >&2
    exit 1
  }
}

cargo_build() {
  if [[ "${PROFILE}" == "release" ]]; then
    cargo build "$@" --release
  else
    cargo build "$@"
  fi
}

rust_target_dir() {
  local target_dir="${CARGO_TARGET_DIR:-${RUST_DIR}/target}"
  if [[ "${PROFILE}" == "release" ]]; then
    echo "${target_dir}/release"
  else
    echo "${target_dir}/debug"
  fi
}

workspace_version() {
  awk '
    /^\[workspace.package\]/ { in_workspace_package = 1; next }
    /^\[/ { in_workspace_package = 0 }
    in_workspace_package && /^version = / {
      gsub(/"/, "", $3)
      print $3
      exit
    }
  ' "${RUST_DIR}/Cargo.toml"
}

package_arch() {
  case "$(uname -m)" in
    x86_64|amd64)
      echo "amd64"
      ;;
    aarch64|arm64)
      echo "arm64"
      ;;
    *)
      uname -m
      ;;
  esac
}

package_platform() {
  case "$(uname -s)" in
    Darwin)
      echo "macos"
      ;;
    Linux)
      echo "linux"
      ;;
    *)
      uname -s | tr '[:upper:]' '[:lower:]'
      ;;
  esac
}

desktop_version() {
  node -e "console.log(require('${REPO_ROOT}/talos-app/desktop/package.json').version)"
}

reset_product_dir() {
  case "${TARGET}" in
    tui|connections) rm -rf "${PRODUCT_DIR:?}/${TARGET}" ;;
    all|server|server-bin|webui|desktop|desktop-mac|desktop-linux) rm -rf "${PRODUCT_DIR}" ;;
    *) return ;;
  esac
  mkdir -p "${PRODUCT_DIR}"
}

copy_rust_binary_as() {
  local binary_name="$1"
  local output_path="$2"
  mkdir -p "$(dirname "${output_path}")"
  cp "$(rust_target_dir)/${binary_name}" "${output_path}"
  chmod 755 "${output_path}"
}

copy_linux_sandbox_runtime() {
  local binary_dir="$1"
  if [[ "$(package_platform)" == "linux" ]]; then
    cargo_build --manifest-path "${RUST_DIR}/Cargo.toml" \
      -p talos-linux-sandbox --bin talos-linux-sandbox-launcher
    copy_rust_binary_as "talos-linux-sandbox-launcher" \
      "${binary_dir}/talos-linux-sandbox-launcher"
  fi
}

copy_conf_template() {
  local output_dir="$1"
  mkdir -p "${output_dir}/conf"
  cp "${CONF_DIR}/talos-prod.yaml" "${output_dir}/conf/talos.yaml"
}

copy_conf_resource() {
  local output_dir="$1"
  copy_conf_template "${output_dir}"
  rm -rf "${output_dir}/conf/migrations"
  cp -R "${CONF_DIR}/migrations" "${output_dir}/conf/migrations"
}

copy_license_resources() {
  local output_dir="$1"
  cp "${REPO_ROOT}/LICENSE" "${output_dir}/LICENSE"
  cp "${REPO_ROOT}/NOTICE" "${output_dir}/NOTICE"
  cp "${REPO_ROOT}/THIRD_PARTY_NOTICES" "${output_dir}/THIRD_PARTY_NOTICES"
}

cleanup_desktop_package_dir() {
  local package_dir="$1"
  find "${package_dir}" -mindepth 1 -maxdepth 1 -type d \
    \( -name "mac-*" -o -name "linux-unpacked" -o -name "linux-*-unpacked" \) \
    -exec rm -rf {} +
  rm -f "${package_dir}"/builder-*.yml
}

write_sha256sums() {
  local package_dir="$1"
  local checksum_file="${package_dir}/SHA256SUMS"
  rm -f "${checksum_file}"
  (
    cd "${package_dir}"
    for artifact in *.tar.gz *.dmg *.AppImage *.deb *.blockmap; do
      [[ -e "${artifact}" ]] || continue
      shasum -a 256 "${artifact}"
    done
  ) >"${checksum_file}"
}

native_package_version() {
  local product="$1"
  local source_version
  local version
  source_version="$(workspace_version)"
  version="${2:-${source_version}}"
  if [[ "${version}" != "${source_version}" ]]; then
    echo "${product} package version ${version} does not match Talos binary version ${source_version}." >&2
    exit 1
  fi
  printf '%s\n' "${version}"
}

build_server() {
  echo "Building Talos server and connections..."
  cargo_build --manifest-path "${RUST_DIR}/Cargo.toml" -p talos-server --bin talos-server
  cargo_build --manifest-path "${RUST_DIR}/Cargo.toml" -p talos-connections-bin --bin talos-connections
  copy_rust_binary_as "talos-server" "${PRODUCT_DIR}/server/talos-server"
  copy_rust_binary_as "talos-connections" "${PRODUCT_DIR}/server/talos-connections"
  copy_linux_sandbox_runtime "${PRODUCT_DIR}/server"
  copy_conf_resource "${PRODUCT_DIR}/server"
  cp "${CONF_DIR}/talos-connections.yaml" "${PRODUCT_DIR}/server/conf/"
  copy_license_resources "${PRODUCT_DIR}/server"
}

build_server_webui() {
  echo "Building deployable Talos server+WebUI package..."
  require_pnpm
  cargo_build --manifest-path "${RUST_DIR}/Cargo.toml" -p talos-server --bin talos-server
  cargo_build --manifest-path "${RUST_DIR}/Cargo.toml" -p talos-connections-bin --bin talos-connections
  pnpm --dir "${REPO_ROOT}/talos-app" --filter talos-web build

  local version="${SERVER_PACKAGE_VERSION:-$(workspace_version)}"
  local archive_dir="${PRODUCT_DIR}/server"
  local staging_dir="${PRODUCT_DIR}/.staging/talos-server"
  local archive_path
  archive_path="${archive_dir}/Talos-Server-${version}-$(package_platform)-$(package_arch).tar.gz"
  rm -rf "${staging_dir}" "${archive_dir}"
  mkdir -p "${staging_dir}/bin" "${staging_dir}/webui" "${archive_dir}"

  if [[ -d "${BUILD_ASSET_DIR}/server" ]]; then
    cp -R "${BUILD_ASSET_DIR}/server/." "${staging_dir}/"
    rm -f "${staging_dir}/Dockerfile" "${staging_dir}/Dockerfile.dockerignore"
  fi
  copy_rust_binary_as "talos-server" "${staging_dir}/bin/talos-server"
  copy_rust_binary_as "talos-connections" "${staging_dir}/bin/talos-connections"
  copy_linux_sandbox_runtime "${staging_dir}/bin"
  copy_conf_resource "${staging_dir}"
  cp "${CONF_DIR}/talos-connections.yaml" "${staging_dir}/conf/"
  copy_license_resources "${staging_dir}"
  cp -R "${REPO_ROOT}/talos-app/web/dist/." "${staging_dir}/webui/"
  tar -czf "${archive_path}" -C "${staging_dir}" .
  rm -rf "${PRODUCT_DIR}/.staging"
}

build_server_image() {
  require_docker

  local context_dir="${DOCKER_BUILD_CONTEXT:-$(dirname "${REPO_ROOT}")}"
  local image_name="${SERVER_IMAGE_NAME:-talos-server}"
  local version="${SERVER_PACKAGE_VERSION:-$(workspace_version)}"
  local tags="${SERVER_IMAGE_TAGS:-${version}}"
  local platforms="${SERVER_IMAGE_PLATFORMS:-}"
  local push="${SERVER_IMAGE_PUSH:-0}"
  local revision
  revision="$(git -C "${REPO_ROOT}" rev-parse --short HEAD 2>/dev/null || echo unknown)"

  if [[ ! -d "${context_dir}/talos" ]]; then
    echo "Docker build context must contain the talos/ repository: ${context_dir}" >&2
    exit 1
  fi
  if [[ "${push}" != "1" && "${platforms}" == *,* ]]; then
    echo "Multi-platform Docker builds require SERVER_IMAGE_PUSH=1." >&2
    exit 1
  fi

  local args=(
    build
    -f "${BUILD_ASSET_DIR}/server/Dockerfile"
    --build-arg "VERSION=${version}"
    --build-arg "REVISION=${revision}"
  )
  if [[ -n "${platforms}" ]]; then
    args+=(--platform "${platforms}")
  fi
  for tag in ${tags//,/ }; do
    [[ -n "${tag}" ]] || continue
    args+=(-t "${image_name}:${tag}")
  done
  if [[ "${push}" == "1" ]]; then
    args+=(--push)
  else
    args+=(--load)
  fi
  args+=("${context_dir}")

  echo "Building Talos server Docker image..."
  docker buildx "${args[@]}"
}

build_server_product() {
  build_server_webui
  if [[ "${SERVER_IMAGE:-0}" == "1" ]]; then
    build_server_image
  fi
}

package_native() {
  local package_dir="${PRODUCT_DIR}/$1"
  local product="$2" binary="$3" version="$4"
  local archive_path
  archive_path="${package_dir}/Talos-${product}-${version}-$(package_platform)-$(package_arch).tar.gz"
  copy_rust_binary_as "${binary}" "${package_dir}/bin/${binary}"
  copy_linux_sandbox_runtime "${package_dir}/bin"
  copy_conf_resource "${package_dir}"
  copy_license_resources "${package_dir}"
  tar -czf "${archive_path}" -C "${package_dir}" bin conf LICENSE NOTICE THIRD_PARTY_NOTICES
  write_sha256sums "${package_dir}"
}

build_tui() {
  local version
  version="$(native_package_version TUI "${TUI_PACKAGE_VERSION:-}")"
  echo "Building Talos TUI..."
  cargo_build --manifest-path "${RUST_DIR}/Cargo.toml" -p talos-tui --bin talos --features acp
  package_native tui TUI talos "${version}"
}

build_connections() {
  local version
  version="$(native_package_version Connections "${CONNECTIONS_PACKAGE_VERSION:-}")"
  echo "Building Talos Connections..."
  require_pnpm
  cargo_build --manifest-path "${RUST_DIR}/Cargo.toml" -p talos-connections-bin --bin talos-connections
  pnpm --dir "${REPO_ROOT}/talos-app" --filter talos-web build
  local package_dir="${PRODUCT_DIR}/connections"
  local web_dist_dir="${TALOS_WEB_DIST_DIR:-${REPO_ROOT}/talos-app/web/dist}"
  local archive_path
  archive_path="${package_dir}/Talos-Connections-${version}-$(package_platform)-$(package_arch).tar.gz"
  rm -rf "${package_dir}"
  mkdir -p "${package_dir}/bin" "${package_dir}/webui"
  copy_rust_binary_as "talos-connections" "${package_dir}/bin/talos-connections"
  mkdir -p "${package_dir}/conf"
  cp "${CONF_DIR}/talos-connections.yaml" "${package_dir}/conf/"
  copy_license_resources "${package_dir}"
  cp -R "${web_dist_dir}/." "${package_dir}/webui/"
  tar -czf "${archive_path}" -C "${package_dir}" bin conf webui LICENSE NOTICE THIRD_PARTY_NOTICES
  write_sha256sums "${package_dir}"
}

build_webui() {
  echo "Building Talos WebUI..."
  require_pnpm
  pnpm --dir "${REPO_ROOT}/talos-app" --filter talos-web build
  rm -rf "${PRODUCT_DIR}/webui"
  mkdir -p "${PRODUCT_DIR}/webui"
  cp -R "${REPO_ROOT}/talos-app/web/dist/." "${PRODUCT_DIR}/webui/"
}

build_desktop() {
  echo "Building Talos Desktop..."
  require_pnpm
  pnpm --dir "${REPO_ROOT}/talos-app" --filter talos-desktop build
  rm -rf "${PRODUCT_DIR}/desktop"
  mkdir -p "${PRODUCT_DIR}/desktop"
  cp -R "${REPO_ROOT}/talos-app/desktop/dist/." "${PRODUCT_DIR}/desktop/"
  copy_conf_resource "${PRODUCT_DIR}/desktop"
  mkdir -p "${PRODUCT_DIR}/desktop/web"
  cp -R "${REPO_ROOT}/talos-app/web/dist/." "${PRODUCT_DIR}/desktop/web/"
}

build_desktop_dmg() {
  echo "Building Talos Desktop DMG..."
  require_pnpm
  TALOS_DESKTOP_APP_SERVER_FEATURES="acp${TALOS_DESKTOP_APP_SERVER_FEATURES:+,${TALOS_DESKTOP_APP_SERVER_FEATURES}}" \
  TALOS_DESKTOP_PACKAGE_TARGET="desktop-mac" \
  TALOS_DESKTOP_PACKAGE_DIR="${PRODUCT_DIR}/desktop-mac" \
    pnpm --dir "${REPO_ROOT}/talos-app" --filter talos-desktop package:mac
  cleanup_desktop_package_dir "${PRODUCT_DIR}/desktop-mac"
}

build_desktop_linux() {
  echo "Building Talos Desktop Linux packages..."
  require_pnpm
  TALOS_DESKTOP_APP_SERVER_FEATURES="acp${TALOS_DESKTOP_APP_SERVER_FEATURES:+,${TALOS_DESKTOP_APP_SERVER_FEATURES}}" \
  TALOS_DESKTOP_PACKAGE_TARGET="desktop-linux" \
  TALOS_PACKAGE_ARCH="$(package_arch)" \
  TALOS_DESKTOP_PACKAGE_DIR="${PRODUCT_DIR}/desktop-linux" \
    pnpm --dir "${REPO_ROOT}/talos-app" --filter talos-desktop package:linux
  cleanup_desktop_package_dir "${PRODUCT_DIR}/desktop-linux"
  write_sha256sums "${PRODUCT_DIR}/desktop-linux"
}

require_rust
reset_product_dir

case "${TARGET}" in
  all)
    build_server_product
    build_tui
    build_connections
    build_desktop_dmg
    build_desktop_linux
    ;;
  server)
    build_server_product
    ;;
  server-bin)
    build_server
    ;;
  tui)
    build_tui
    ;;
  connections)
    build_connections
    ;;
  webui)
    build_webui
    ;;
  desktop)
    build_desktop
    ;;
  desktop-mac)
    build_desktop_dmg
    ;;
  desktop-linux)
    build_desktop_linux
    ;;
  -h|--help|help)
    usage
    ;;
  *)
    usage >&2
    exit 1
    ;;
esac

echo "Build target '${TARGET}' completed."
echo "Products written to: ${PRODUCT_DIR}"

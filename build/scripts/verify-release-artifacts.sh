#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
PROFILE="${PROFILE:-dev}"
PRODUCT_DIR="${PRODUCT_DIR:-${REPO_ROOT}/dist/products/${PROFILE}}"
VERIFY_TARGET="${1:-all}"

require_file() {
  local pattern="$1"
  if ! compgen -G "${pattern}" >/dev/null; then
    echo "Missing required artifact: ${pattern}" >&2
    exit 1
  fi
}

verify_archive_licenses() {
  local archive_path="$1"
  for name in LICENSE NOTICE THIRD_PARTY_NOTICES; do
    if ! tar -tzf "${archive_path}" | grep -E "^(\\./)?${name}$" >/dev/null; then
      echo "Missing ${name} in ${archive_path}" >&2
      exit 1
    fi
  done
}

verify_server_config_template() {
  local archive_path
  archive_path="$(find "${PRODUCT_DIR}/server" -maxdepth 1 -name "Talos-Server-*.tar.gz" | head -n 1)"
  verify_archive_licenses "${archive_path}"
  if ! tar -tzf "${archive_path}" | grep -E '^(\./)?bin/talos-server$' >/dev/null; then
    echo "Missing server binary in ${archive_path}" >&2
    exit 1
  fi
  if ! tar -tzf "${archive_path}" | grep -E '^(\./)?bin/talos-connections$' >/dev/null; then
    echo "Missing connections binary in ${archive_path}" >&2
    exit 1
  fi
  if [[ "$(basename "${archive_path}")" == *linux* ]] \
    && ! tar -tzf "${archive_path}" | grep -E '^(\./)?bin/talos-linux-sandbox-launcher$' >/dev/null; then
    echo "Missing Linux sandbox launcher in ${archive_path}" >&2
    exit 1
  fi
  if ! tar -tzf "${archive_path}" | grep -E '^(\./)?conf/talos.yaml$' >/dev/null; then
    echo "Missing server config template in ${archive_path}" >&2
    exit 1
  fi
  if ! tar -tzf "${archive_path}" | grep -E '^(\./)?conf/talos-connections.yaml$' >/dev/null; then
    echo "Missing connections config template in ${archive_path}" >&2
    exit 1
  fi
  if ! tar -tzf "${archive_path}" | grep -E '^(\./)?conf/migrations/sqlite/.+\.sql$' >/dev/null; then
    echo "Missing server SQLite migrations in ${archive_path}" >&2
    exit 1
  fi
  if ! tar -tzf "${archive_path}" | grep -E '^(\./)?webui/index\.html$' >/dev/null; then
    echo "Missing server WebUI assets in ${archive_path}" >&2
    exit 1
  fi
}

verify_native() {
  local package_dir="${PRODUCT_DIR}/$1"
  local product="$2" binary="$3"
  require_file "${package_dir}/Talos-${product}-*.tar.gz"
  require_file "${package_dir}/SHA256SUMS"
  (
    cd "${package_dir}"
    shasum -a 256 -c SHA256SUMS
  )
  local archive_path
  archive_path="$(find "${package_dir}" -maxdepth 1 -name "Talos-${product}-*.tar.gz" | head -n 1)"
  verify_archive_licenses "${archive_path}"
  if ! tar -tzf "${archive_path}" | grep -Fx "bin/${binary}" >/dev/null; then
    echo "Missing ${product} binary in ${archive_path}" >&2
    exit 1
  fi
  local template=talos.yaml
  if [[ "${product}" == "Connections" ]]; then
    template=talos-connections.yaml
  fi
  if ! tar -tzf "${archive_path}" | grep -Fx "conf/${template}" >/dev/null; then
    echo "Missing ${product} config template in ${archive_path}" >&2
    exit 1
  fi
  if [[ "${product}" == "Connections" ]]; then
    if tar -tzf "${archive_path}" | grep -E '^(\./)?bin/talos-linux-sandbox-launcher$' >/dev/null; then
      echo "Unexpected Linux sandbox launcher in ${archive_path}" >&2
      exit 1
    fi
    if tar -tzf "${archive_path}" | grep -E '^(\./)?conf/migrations/' >/dev/null; then
      echo "Unexpected SQLite migrations in ${archive_path}" >&2
      exit 1
    fi
    if ! tar -tzf "${archive_path}" | grep -E '^webui/index\.html$' >/dev/null; then
      echo "Missing ${product} WebUI assets in ${archive_path}" >&2
      exit 1
    fi
  else
    if [[ "$(basename "${archive_path}")" == *linux* ]] \
      && ! tar -tzf "${archive_path}" | grep -E '^bin/talos-linux-sandbox-launcher$' >/dev/null; then
      echo "Missing Linux sandbox launcher in ${archive_path}" >&2
      exit 1
    fi
    if ! tar -tzf "${archive_path}" | grep -E '^conf/migrations/sqlite/.+\.sql$' >/dev/null; then
      echo "Missing ${product} SQLite migrations in ${archive_path}" >&2
      exit 1
    fi
  fi
}

verify_macos_app_server() {
  if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "Skipping macOS DMG app-server inspection on non-Darwin host."
    return
  fi

  local dmg_path
  dmg_path="$(find "${PRODUCT_DIR}/desktop-mac" -maxdepth 1 -name "Talos-*.dmg" | head -n 1)"
  local mount_dir
  mount_dir="$(mktemp -d "${TMPDIR:-/tmp}/talos-dmg.XXXXXX")"
  hdiutil attach -nobrowse -readonly -mountpoint "${mount_dir}" "${dmg_path}" >/dev/null
  trap 'hdiutil detach "${mount_dir}" >/dev/null 2>&1 || true; rm -rf "${mount_dir}"' RETURN

  local app_server="${mount_dir}/Talos.app/Contents/Resources/app-server/app-server"
  if [[ ! -x "${app_server}" ]]; then
    echo "Missing packaged macOS app-server binary: ${app_server}" >&2
    exit 1
  fi
  local config_template="${mount_dir}/Talos.app/Contents/Resources/conf/talos.yaml"
  if [[ ! -f "${config_template}" ]]; then
    echo "Missing packaged macOS config template: ${config_template}" >&2
    exit 1
  fi
  for license_file in LICENSE NOTICE THIRD_PARTY_NOTICES; do
    if [[ ! -f "${mount_dir}/Talos.app/Contents/Resources/licenses/${license_file}" ]]; then
      echo "Missing packaged ${license_file} in macOS app." >&2
      exit 1
    fi
  done
  local sqlite_migrations="${mount_dir}/Talos.app/Contents/Resources/conf/migrations/sqlite"
  if ! find "${sqlite_migrations}" -maxdepth 1 -name '*.sql' -print -quit | grep -q .; then
    echo "Missing packaged macOS SQLite migrations: ${sqlite_migrations}" >&2
    exit 1
  fi

  hdiutil detach "${mount_dir}" >/dev/null
  rm -rf "${mount_dir}"
  trap - RETURN
}

verify_linux_app_server() {
  if [[ "$(uname -s)" != "Linux" ]]; then
    echo "Skipping Linux AppImage app-server inspection on non-Linux host."
    return
  fi

  local app_image
  app_image="$(find "${PRODUCT_DIR}/desktop-linux" -maxdepth 1 -name 'Talos-*.AppImage' | head -n 1)"
  local extract_dir
  extract_dir="$(mktemp -d "${TMPDIR:-/tmp}/talos-appimage.XXXXXX")"
  (
    cd "${extract_dir}"
    "${app_image}" --appimage-extract >/dev/null
  )
  trap 'rm -rf "${extract_dir}"' RETURN

  local app_server="${extract_dir}/squashfs-root/resources/app-server/app-server"
  local launcher="${extract_dir}/squashfs-root/resources/app-server/talos-linux-sandbox-launcher"
  if [[ ! -x "${app_server}" ]]; then
    echo "Missing packaged Linux app-server binary: ${app_server}" >&2
    exit 1
  fi
  for license_file in LICENSE NOTICE THIRD_PARTY_NOTICES; do
    if [[ ! -f "${extract_dir}/squashfs-root/resources/licenses/${license_file}" ]]; then
      echo "Missing packaged ${license_file} in Linux AppImage." >&2
      exit 1
    fi
  done
  if [[ ! -x "${launcher}" ]]; then
    echo "Missing packaged Linux sandbox launcher: ${launcher}" >&2
    exit 1
  fi

  local app_entry="${extract_dir}/squashfs-root/talos-desktop.desktop"
  grep -Fxq 'Exec=AppRun --class=talos-desktop %U' "${app_entry}"
  local arch machine binary
  arch="$(dpkg --print-architecture)"
  case "${arch}" in
    amd64) machine="Advanced Micro Devices X86-64" ;;
    arm64) machine="AArch64" ;;
    *) echo "Unsupported Linux Desktop architecture: ${arch}" >&2; exit 1 ;;
  esac
  local deb="${app_image%.AppImage}.deb"
  local root="${extract_dir}/deb"
  [[ "${deb}" == *-linux-"${arch}".deb ]]
  grep -Fq "  $(basename "${deb}")" "${PRODUCT_DIR}/desktop-linux/SHA256SUMS"
  [[ "$(dpkg-deb -f "${deb}" Architecture)" == "${arch}" ]]
  dpkg-deb -R "${deb}" "${root}"
  local entry="${root}/usr/share/applications/talos-desktop.desktop"
  local install="${root}/opt/Talos"
  for binary in "${install}/talos-desktop" "${install}/resources/app-server/"{app-server,talos-linux-sandbox-launcher}; do
    [[ -x "${binary}" ]]
    LC_ALL=C readelf -h "${binary}" | grep -E "Machine: +${machine}$" >/dev/null || {
      echo "Expected ${arch} executable: ${binary}" >&2
      exit 1
    }
  done
  [[ ! -u "${install}/chrome-sandbox" && -s "${root}/usr/share/pixmaps/talos-desktop.png" ]]
  [[ -x "${root}/DEBIAN/postinst" && -x "${root}/DEBIAN/prerm" ]]
  grep -Fxq 'Exec=/opt/Talos/talos-desktop' "${entry}"
  grep -Fxq 'StartupWMClass=talos-desktop' "${entry}"
  grep -Fxq 'Icon=talos-desktop' "${entry}"
  [[ ! -e "${root}/etc/apparmor.d" ]]
  grep -Fq ' /opt/Talos/talos-desktop flags=' "${root}/usr/share/talos-desktop/opt.Talos.talos-desktop"
  diff -qr "${extract_dir}/squashfs-root/resources" "${install}/resources"

  rm -rf "${extract_dir}"
  trap - RETURN
}

case "${VERIFY_TARGET}" in
  server)
    require_file "${PRODUCT_DIR}/server/Talos-Server-*.tar.gz"
    verify_server_config_template
    ;;
  tui)
    verify_native tui TUI talos
    ;;
  connections)
    verify_native connections Connections talos-connections
    ;;
  desktop-mac)
    require_file "${PRODUCT_DIR}/desktop-mac/Talos-*.dmg"
    verify_macos_app_server
    ;;
  desktop-linux)
    require_file "${PRODUCT_DIR}/desktop-linux/Talos-*.AppImage"
    require_file "${PRODUCT_DIR}/desktop-linux/SHA256SUMS"
    (
      cd "${PRODUCT_DIR}/desktop-linux"
      shasum -a 256 -c SHA256SUMS
    )
    verify_linux_app_server
    ;;
  all)
    require_file "${PRODUCT_DIR}/server/Talos-Server-*.tar.gz"
    require_file "${PRODUCT_DIR}/desktop-mac/Talos-*.dmg"
    require_file "${PRODUCT_DIR}/desktop-linux/Talos-*.AppImage"
    require_file "${PRODUCT_DIR}/desktop-linux/SHA256SUMS"
    (
      cd "${PRODUCT_DIR}/desktop-linux"
      shasum -a 256 -c SHA256SUMS
    )
    verify_server_config_template
    verify_native tui TUI talos
    verify_native connections Connections talos-connections
    verify_macos_app_server
    verify_linux_app_server

    if [[ "${TALOS_VERIFY_MAC_SIGNATURE:-0}" == "1" ]]; then
      dmg_path="$(find "${PRODUCT_DIR}/desktop-mac" -maxdepth 1 -name "Talos-*.dmg" | head -n 1)"
      spctl -a -t open --context context:primary-signature -v "${dmg_path}"
      xcrun stapler validate "${dmg_path}"
    fi
    ;;
  *)
    echo "Unsupported verification target: ${VERIFY_TARGET}" >&2
    exit 1
    ;;
esac

echo "Release artifacts verified (${VERIFY_TARGET}): ${PRODUCT_DIR}"

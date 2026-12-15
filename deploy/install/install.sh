#!/bin/sh
set +x
set -eu

# Remove the secret from the environment before executing any subprocess.
unset enrollment_code
enrollment_code="${TALOS_WORKER_CODE:-}"
unset TALOS_WORKER_CODE
tty_state=""
service_temp=""
PROGRAM_NAME="talos-install"
DEFAULT_RELEASE_BASE_URL="https://github.com/apilots/talos/releases"
LEGACY_RELEASE_BASE_URL="https://github.com/apilots/talos-releases/releases"
release_url_override="${TALOS_RELEASE_BASE_URL:-}"
release_base_url="${release_url_override:-${DEFAULT_RELEASE_BASE_URL}}"
requested_version="${TALOS_VERSION:-}"
local_package=""
component=""
temp_dir=""
staging_dir=""
current_temp=""
lock_dir=""
lock_acquired=0
atomic_mv_mode=""

usage() {
  cat <<'EOF'
Install the Talos TUI or standalone Worker release bundle for the current platform.

Usage:
  install.sh [--tui | --worker] [--version <version>] [--package <path>]

Choose a component interactively or supply --tui or --worker.
Worker installs a user service (systemd with linger on Linux, a login
LaunchAgent on macOS). First installation requires a one-time code from
Add Computer. Only use a command from your own account. Upgrade without a code.
The installed Worker defaults to TALOS_HOME=$HOME/.talos-worker.
--package installs a local Talos-<TUI|Worker>-<version>-<platform>-<arch>.tar.gz
with checksums.txt from the same directory, without network access or curl.
An explicit version must match the package filename.

Environment:
  TALOS_WORKER_CODE         One-time code for noninteractive Worker installation.
  TALOS_VERSION             Release version when --version is omitted.
  TALOS_INSTALL_ROOT        Managed installation root.
                            Default: $XDG_DATA_HOME/talos or $HOME/.local/share/talos
  TALOS_BIN_DIR             User command directory. Default: $HOME/.local/bin
  TALOS_RELEASE_BASE_URL    Release URL override for mirrors and testing.
EOF
}

die() {
  printf '%s: %s\n' "${PROGRAM_NAME}" "$*" >&2
  exit 1
}

cleanup() {
  if [ -n "${tty_state}" ]; then
    stty "${tty_state}" </dev/tty || true
  fi
  if [ -n "${service_temp}" ]; then
    rm -f "${service_temp}" || true
  fi
  if [ -n "${staging_dir}" ] && [ -d "${staging_dir}" ]; then
    rm -rf "${staging_dir}" || true
  fi
  if [ -n "${temp_dir}" ] && [ -d "${temp_dir}" ]; then
    rm -rf "${temp_dir}" || true
  fi
  if [ -n "${current_temp}" ] && [ -L "${current_temp}" ]; then
    rm -f "${current_temp}" || true
  fi
  if [ "${lock_acquired}" -eq 1 ] && [ -n "${lock_dir}" ]; then
    rmdir "${lock_dir}" 2>/dev/null || true
  fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

require_command() {
  command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

download_file() {
  url="$1"
  output="$2"
  case "${url}" in
    https://*) curl --proto '=https' --tlsv1.2 -fsSL "${url}" -o "${output}" ;;
    file://*) curl -fsSL "${url}" -o "${output}" ;;
    *) die "release URL must use https or file: ${url}" ;;
  esac
}

resolve_latest_version() {
  latest_url="${release_base_url}/latest"
  case "${latest_url}" in
    https://*)
      effective_url="$(curl --proto '=https' --tlsv1.2 -fsSL \
        -o /dev/null -w '%{url_effective}' "${latest_url}")" || return 1
      ;;
    *) return 1 ;;
  esac
  latest_tag="${effective_url%/}"
  latest_tag="${latest_tag##*/}"
  case "${latest_tag}" in
    v?*) printf '%s\n' "${latest_tag#v}" ;;
    *) return 1 ;;
  esac
}

try_download_file() {
  url="$1"
  output="$2"
  case "${url}" in
    https://*) curl --proto '=https' --tlsv1.2 -fsSL "${url}" -o "${output}" ;;
    file://*) curl -fsSL "${url}" -o "${output}" ;;
    *) return 1 ;;
  esac
}

sha256_file() {
  path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${path}" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "${path}" | awk '{print $1}'
  else
    die "sha256sum or shasum is required"
  fi
}

prepare_release_files() {
  checksums_path="${temp_dir}/checksums.txt"
  archive_path="${temp_dir}/${asset_name}"
  if [ -n "${local_package}" ]; then
    cp "${local_package}" "${archive_path}"
    cp "$(dirname "${local_package}")/checksums.txt" "${checksums_path}"
    return
  fi

  download_base="${release_base_url}/download/v${version}"
  printf 'Downloading Talos %s %s for %s-%s...\n' "${product}" "${version}" "${platform}" "${arch}"
  if [ -n "${release_url_override}" ] || [ "${component}" = worker ]; then
    download_file "${download_base}/checksums.txt" "${checksums_path}"
    download_file "${download_base}/${asset_name}" "${archive_path}"
  elif ! try_download_file "${download_base}/checksums.txt" "${checksums_path}" \
    || ! try_download_file "${download_base}/${asset_name}" "${archive_path}"; then
    rm -f "${checksums_path}" "${archive_path}"
    printf 'Talos release v%s is not available; checking the archived release.\n' "${version}" >&2
    release_base_url="${LEGACY_RELEASE_BASE_URL}"
    download_base="${release_base_url}/download/v${version}"
    download_file "${download_base}/checksums.txt" "${checksums_path}"
    download_file "${download_base}/${asset_name}" "${archive_path}"
  fi
}

verify_release_checksum() {
  expected_checksum="$(awk -v target="${asset_name}" '
    {
      path = $2
      sub(/^\.\//, "", path)
      if (path == target) {
        print tolower($1)
        exit
      }
    }
  ' "${checksums_path}")"
  [ -n "${expected_checksum}" ] || die "checksum entry not found for ${asset_name}"
  actual_checksum="$(sha256_file "${archive_path}" | tr '[:upper:]' '[:lower:]')"
  [ "${actual_checksum}" = "${expected_checksum}" ] \
    || die "checksum mismatch for ${asset_name}"
}

validate_bundle() {
  bundle_root="$1"
  bundle_symlink="$(find "${bundle_root}" -type l -print -quit)"
  [ -z "${bundle_symlink}" ] || die "bundle contains an unsupported symlink: ${bundle_symlink}"
  [ -x "${bundle_root}/bin/${binary}" ] || die "bundle is missing executable bin/${binary}"
  if [ "${component}" = worker ] && [ "${platform}" = linux ]; then
    [ -x "${bundle_root}/bin/talos-linux-sandbox-launcher" ] || die "bundle is missing Linux sandbox launcher"
  fi
  [ -f "${bundle_root}/conf/talos.yaml" ] || die "bundle is missing conf/talos.yaml"
  [ -f "${bundle_root}/conf/migrations/postgres/README.md" ] \
    || die "bundle is missing the PostgreSQL migration marker"
  set -- "${bundle_root}"/conf/migrations/sqlite/*.sql
  [ -f "$1" ] || die "bundle is missing SQLite migrations"
}

write_bundle_manifest() {
  bundle_root="$1"
  manifest_path="$2"
  (
    cd "${bundle_root}"
    find bin conf -type f -print | LC_ALL=C sort | while IFS= read -r relative_path; do
      file_checksum="$(sha256_file "${relative_path}")"
      printf '%s  %s\n' "${file_checksum}" "${relative_path}"
    done
  ) >"${manifest_path}"
}

validate_installed_bundle() {
  bundle_root="$1"
  checksum_marker="${bundle_root}/.talos-release-checksum"
  installed_manifest="${bundle_root}/.talos-bundle-manifest"
  generated_manifest="${temp_dir}/installed-bundle-manifest"

  validate_bundle "${bundle_root}"
  [ -f "${checksum_marker}" ] || die "installed bundle is missing its checksum marker: ${bundle_root}"
  installed_checksum="$(cat "${checksum_marker}")"
  [ "${#installed_checksum}" -eq 64 ] \
    || die "installed bundle has an invalid checksum marker: ${bundle_root}"
  case "${installed_checksum}" in
    *[!0-9A-Fa-f]*) die "installed bundle has an invalid checksum marker: ${bundle_root}" ;;
  esac
  [ -f "${installed_manifest}" ] || die "installed bundle is missing its content manifest: ${bundle_root}"
  write_bundle_manifest "${bundle_root}" "${generated_manifest}"
  cmp -s "${installed_manifest}" "${generated_manifest}" \
    || die "installed bundle content has changed: ${bundle_root}"
}

validate_archive_members() {
  archive="$1"
  member_list="${temp_dir}/archive-members.txt"
  tar -tzf "${archive}" >"${member_list}" || die "could not list release archive"
  while IFS= read -r member; do
    case "${member}" in
      /*|../*|*/../*|*/..) die "release archive contains an unsafe path: ${member}" ;;
    esac
  done <"${member_list}"
}

write_launcher() {
  launcher_dir="$1"
  launcher_path="${launcher_dir}/${binary}"
  launcher_temp="${launcher_dir}/.talos-launcher.$$"
  mkdir -p "${launcher_dir}"
  cat >"${launcher_temp}" <<'EOF'
#!/bin/sh
set -eu

launcher_path="$0"
while [ -L "${launcher_path}" ]; do
  link_target="$(readlink "${launcher_path}")"
  case "${link_target}" in
    /*) launcher_path="${link_target}" ;;
    *) launcher_path="$(dirname "${launcher_path}")/${link_target}" ;;
  esac
done
binary="${launcher_path##*/}"
launcher_dir="$(CDPATH= cd -- "$(dirname -- "${launcher_path}")" && pwd)"
install_root="$(dirname "${launcher_dir}")"
if ! resource_dir="$(CDPATH= cd -- "${install_root}/current" && pwd -P)"; then
  printf '%s: active installation is missing under %s\n' "${binary}" "${install_root}" >&2
  exit 1
fi
export TALOS_RESOURCE_DIR="${TALOS_RESOURCE_DIR:-${resource_dir}}"
if [ "${binary}" = talos-worker ]; then
  unset TALOS_WORKER_CODE
  export TALOS_HOME="${TALOS_HOME:-${HOME}/.talos-worker}"
  if [ "$#" -eq 0 ]; then set -- --personal; fi
fi
exec "${resource_dir}/bin/${binary}" "$@"
EOF
  chmod 755 "${launcher_temp}"
  mv -f "${launcher_temp}" "${launcher_path}"
}

replace_symlink_atomically() {
  source_path="$1"
  destination_path="$2"
  case "${atomic_mv_mode}" in
    no-target-directory) mv -Tf "${source_path}" "${destination_path}" ;;
    no-follow) mv -hf "${source_path}" "${destination_path}" ;;
    *) die "atomic move mode was not initialized" ;;
  esac
}

acquire_install_lock() {
  mkdir -p "${install_root}"
  lock_dir="${install_root}/.install-lock"
  if ! mkdir "${lock_dir}" 2>/dev/null; then
    die "another installation is active; remove stale lock only after verifying no installer is running: ${lock_dir}"
  fi
  lock_acquired=1
}

choose_component() {
  { printf 'Install Talos [1] TUI or [2] Worker? ' >/dev/tty; } 2>/dev/null \
    || die "no terminal available; specify --tui or --worker"
  IFS= read -r choice </dev/tty || die "could not read selection"
  case "${choice}" in
    1|tui|TUI) component=tui ;;
    2|worker|Worker) component=worker ;;
    *) die "select 1 for TUI or 2 for Worker" ;;
  esac
}

check_code() {
  case "${enrollment_code}" in
    *[!A-Za-z0-9_-]*) die "invalid one-time Worker code" ;;
  esac
  [ "${#enrollment_code}" -eq 43 ] || die "invalid one-time Worker code"
}

prompt_code() {
  require_command stty
  tty_state="$(stty -g 2>/dev/null </dev/tty)" \
    || die "first installation requires a one-time Worker code from Add Computer; run in a terminal or use the command from your own account"
  stty -echo </dev/tty
  printf 'One-time Worker code from Add Computer (input hidden): ' >/dev/tty
  IFS= read -r enrollment_code </dev/tty || die "could not read one-time Worker code"
  stty "${tty_state}" </dev/tty
  tty_state=""
  printf '\n' >/dev/tty
  check_code
}

setup_worker() {
  # Only this short-lived process receives the code, never the service manager.
  printf '%s\n' "${enrollment_code}" | TALOS_HOME="${worker_home}" TALOS_RESOURCE_DIR="${version_dir}" \
    "${version_dir}/bin/talos-worker" --setup
}

prepare_worker() {
  require_command sed
  worker_home="${TALOS_HOME:-${HOME}/.talos-worker}"
  case "${worker_home}" in
    /*) ;;
    *) die "TALOS_HOME must be an absolute path" ;;
  esac
  if [ "${platform}" = linux ]; then
    require_command systemctl
    require_command loginctl
    service_name=talos-worker.service
    service_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
    service_path="${service_dir}/${service_name}"
    systemctl --user show -p Version --value >/dev/null || die "a running systemd user manager is required"
  else
    require_command launchctl
    service_name=love.talos.worker
    service_dir="${HOME}/Library/LaunchAgents"
    service_path="${service_dir}/${service_name}.plist"
    domain="gui/${user_id}"
    launchctl print "${domain}" >/dev/null || die "log in to a macOS GUI session to install the Worker"
  fi
  case "${service_dir}" in
    /*) ;;
    *) die "the service directory must be an absolute path" ;;
  esac
  case "${launcher_target}${worker_home}${service_path}" in
    *[[:cntrl:]]*) die "invalid control character in Worker service paths" ;;
  esac
  if [ -L "${service_path}" ] || { [ -e "${service_path}" ] &&
    { [ ! -f "${service_path}" ] || ! grep -Fq 'Generated by talos-install' "${service_path}"; }; }; then
    die "refusing to overwrite unrelated service: ${service_path}"
  fi
  mkdir -p "${service_dir}"
  service_temp="$(mktemp "${service_dir}/.talos-worker.XXXXXX")"
  if [ "${platform}" = linux ]; then
    write_systemd_unit >"${service_temp}"
    linger="$(loginctl show-user "${user_id}" -p Linger --value)" \
      || die "could not check user lingering; a systemd login session is required"
    if [ "${linger}" != yes ]; then
      loginctl --no-ask-password enable-linger "${user_id}" \
        && [ "$(loginctl show-user "${user_id}" -p Linger --value)" = yes ] \
        || die "could not enable user lingering; ask your administrator to enable linger for this account"
    fi
  else
    write_launch_agent >"${service_temp}"
  fi
  status=0
  setup_worker || status=$?
  if [ "${status}" -eq 3 ] && [ -z "${enrollment_code}" ]; then
    prompt_code
    setup_worker || die "Worker registration failed"
  elif [ "${status}" -ne 0 ]; then
    die "Worker setup failed"
  fi
  unset enrollment_code
}

systemd_escape() {
  printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g; s/%/%%/g'
}

write_systemd_unit() {
  cat <<EOF
# Generated by talos-install
[Unit]
Description=Talos Personal Worker

[Service]
Environment="TALOS_HOME=$(systemd_escape "${worker_home}")"
ExecStart=:/bin/sh "$(systemd_escape "${launcher_target}")" --personal
Restart=always
RestartSec=5

[Install]
WantedBy=default.target
EOF
}

xml_escape() {
  printf '%s' "$1" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g'
}

write_launch_agent() {
  cat <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!-- Generated by talos-install -->
<plist version="1.0">
<dict>
  <key>Label</key><string>${service_name}</string>
  <key>ProgramArguments</key>
  <array><string>$(xml_escape "${launcher_target}")</string><string>--personal</string></array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>TALOS_HOME</key><string>$(xml_escape "${worker_home}")</string>
    <key>PATH</key><string>$(xml_escape "${HOME}")/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>5</integer>
</dict>
</plist>
EOF
}

start_worker_service() {
  mv -f "${service_temp}" "${service_path}"
  service_temp=""
  if [ "${platform}" = linux ]; then
    systemctl --user daemon-reload
    systemctl --user enable "${service_name}"
    systemctl --user restart "${service_name}"
    systemctl --user is-active --quiet "${service_name}" || die "check systemctl --user status ${service_name}"
    printf 'Worker service started. Check status with systemctl --user status %s\n' "${service_name}"
  else
    if launchctl print "${domain}/${service_name}" >/dev/null 2>&1; then
      launchctl bootout "${domain}/${service_name}"
    fi
    launchctl enable "${domain}/${service_name}"
    launchctl bootstrap "${domain}" "${service_path}"
    launchctl print "${domain}/${service_name}" >/dev/null
    printf 'Worker LaunchAgent installed. Check status with launchctl print %s/%s\n' "${domain}" "${service_name}"
  fi
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --tui|--worker)
      [ -z "${component}" ] || die "choose only one of --tui or --worker"
      component="${1#--}"
      shift
      ;;
    --package)
      [ "$#" -ge 2 ] || die "--package requires a value"
      [ -n "$2" ] || die "--package requires a value"
      local_package="$2"
      shift 2
      ;;
    --version)
      [ "$#" -ge 2 ] || die "--version requires a value"
      requested_version="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *) die "unknown argument; see --help" ;;
  esac
done

[ -n "${component}" ] || choose_component
case "${component}" in
  tui) product=TUI; binary=talos ;;
  worker)
    product=Worker
    binary=talos-worker
    require_command id
    user_id="$(id -u)"
    [ "${user_id}" != 0 ] || die "install the Worker as your normal user, without sudo"
    ;;
esac

if [ -n "${enrollment_code}" ]; then
  [ "${component}" = worker ] || die "TALOS_WORKER_CODE requires --worker"
  check_code
fi

for command_name in tar mktemp awk tr find sort cmp cat grep mkdir rmdir rm mv ln chmod readlink dirname uname; do
  require_command "${command_name}"
done
if [ -n "${local_package}" ]; then
  require_command cp
else
  require_command curl
fi

[ -n "${HOME:-}" ] || die "HOME must be set"
release_base_url="${release_base_url%/}"

platform=""
os_name="$(uname -s)"
case "${os_name}" in
  Linux) platform="linux" ;;
  Darwin) platform="macos" ;;
  *) die "unsupported operating system: ${os_name}" ;;
esac

arch=""
machine_arch="$(uname -m)"
case "${machine_arch}" in
  x86_64|amd64) arch="amd64" ;;
  arm64|aarch64) arch="arm64" ;;
  *) die "unsupported architecture: ${machine_arch}" ;;
esac

if mv --help 2>&1 | grep -q -- '-T'; then
  atomic_mv_mode="no-target-directory"
else
  atomic_mv_mode="no-follow"
fi

if [ -n "${local_package}" ]; then
  case "${local_package}" in
    /*) ;;
    *) local_package="./${local_package}" ;;
  esac
  [ -f "${local_package}" ] || die "local package not found: ${local_package}"
  [ -f "$(dirname "${local_package}")/checksums.txt" ] \
    || die "checksums.txt is required beside the local package"
  package_name="${local_package##*/}"
  case "${package_name}" in
    Talos-${product}-*-${platform}-${arch}.tar.gz) ;;
    *) die "local package must be a Talos ${product} archive for ${platform}-${arch}: ${package_name}" ;;
  esac
  package_version="${package_name#Talos-"${product}"-}"
  package_version="${package_version%-"${platform}"-"${arch}".tar.gz}"
  if [ -n "${requested_version}" ] && [ "${requested_version#v}" != "${package_version}" ]; then
    die "requested version does not match local package version: ${package_version}"
  fi
  requested_version="${package_version}"
elif [ -z "${requested_version}" ]; then
  if [ -n "${release_url_override}" ] || [ "${component}" = worker ]; then
    requested_version="$(resolve_latest_version)" \
      || die "could not resolve the latest version from ${release_base_url}"
  elif ! requested_version="$(resolve_latest_version)"; then
    printf 'Talos releases are not available yet; checking archived releases.\n' >&2
    release_base_url="${LEGACY_RELEASE_BASE_URL}"
    requested_version="$(resolve_latest_version)" \
      || die "could not resolve the latest version from ${release_base_url}"
  fi
fi
version="${requested_version#v}"
[ -n "${version}" ] || die "release version must not be empty"
case "${version}" in
  *[!A-Za-z0-9._-]*) die "invalid release version: ${requested_version}" ;;
esac

install_root="${TALOS_INSTALL_ROOT:-${XDG_DATA_HOME:-${HOME}/.local/share}/talos}"
bin_dir="${TALOS_BIN_DIR:-${HOME}/.local/bin}"
case "${install_root}" in
  /*) ;;
  *) die "TALOS_INSTALL_ROOT must be an absolute path: ${install_root}" ;;
esac
case "${bin_dir}" in
  /*) ;;
  *) die "TALOS_BIN_DIR must be an absolute path: ${bin_dir}" ;;
esac
if [ "${component}" = worker ]; then
  install_root="${install_root}/worker"
fi
launcher_dir="${install_root}/launcher"
launcher_target="${launcher_dir}/${binary}"
command_path="${bin_dir}/${binary}"
version_name="${version}-${platform}-${arch}"
version_dir="${install_root}/versions/${version_name}"
asset_name="Talos-${product}-${version}-${platform}-${arch}.tar.gz"

acquire_install_lock
if [ -e "${command_path}" ] || [ -L "${command_path}" ]; then
  if [ ! -L "${command_path}" ] || [ "$(readlink "${command_path}")" != "${launcher_target}" ]; then
    die "refusing to overwrite unrelated command: ${command_path}"
  fi
fi
if [ -e "${install_root}/current" ] && [ ! -L "${install_root}/current" ]; then
  die "refusing to replace non-symlink current path: ${install_root}/current"
fi

temp_dir="$(mktemp -d "${TMPDIR:-/tmp}/talos-install.XXXXXX")"
mkdir -p "${install_root}/versions"
if [ -n "${local_package}" ] || [ ! -d "${version_dir}" ]; then
  prepare_release_files
  verify_release_checksum
fi
already_installed=0
if [ -d "${version_dir}" ]; then
  validate_installed_bundle "${version_dir}"
  if [ -n "${local_package}" ]; then
    [ "${actual_checksum}" = "${installed_checksum}" ] \
      || die "local package differs from installed release: ${version_name}"
  fi
  already_installed=1
else
  validate_archive_members "${archive_path}"
  staging_dir="${install_root}/versions/.${version_name}.installing.$$"
  mkdir "${staging_dir}"
  tar -xzf "${archive_path}" -C "${staging_dir}"
  validate_bundle "${staging_dir}"
  printf '%s\n' "${actual_checksum}" >"${staging_dir}/.talos-release-checksum"
  write_bundle_manifest "${staging_dir}" "${staging_dir}/.talos-bundle-manifest"
  mv "${staging_dir}" "${version_dir}"
  staging_dir=""
fi

if [ "${component}" = worker ]; then
  prepare_worker
fi
write_launcher "${launcher_dir}"
current_temp="${install_root}/.current.$$"
ln -s "versions/${version_name}" "${current_temp}"
replace_symlink_atomically "${current_temp}" "${install_root}/current" \
  || die "could not activate Talos ${product} ${version}"
current_temp=""

mkdir -p "${bin_dir}"
if [ ! -L "${command_path}" ]; then
  ln -s "${launcher_target}" "${command_path}"
fi

if [ "${already_installed}" -eq 1 ]; then
  printf 'Talos %s %s is already installed at %s\n' "${product}" "${version}" "${version_dir}"
else
  printf 'Talos %s %s installed at %s\n' "${product}" "${version}" "${version_dir}"
fi
printf 'Command: %s\n' "${command_path}"
case ":${PATH}:" in
  *":${bin_dir}:"*) ;;
  *) printf 'Add %s to PATH to run %s directly.\n' "${bin_dir}" "${binary}" ;;
esac

if [ "${component}" = worker ]; then
  start_worker_service
fi

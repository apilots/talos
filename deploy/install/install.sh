#!/bin/sh
set +x
set -eu

tty_state=""
PROGRAM_NAME="talos-install"
DEFAULT_RELEASE_BASE_URL="https://github.com/apilots/talos/releases"
release_base_url="${TALOS_RELEASE_BASE_URL:-${DEFAULT_RELEASE_BASE_URL}}"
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
Install a Talos release bundle (TUI, Server, or Connections) for the current platform.

Usage:
  install.sh [--tui | --server | --connections] [--version <version>] [--package <path>]

Choose a component interactively or supply one of --tui, --server, or --connections.
--package installs a local Talos-<TUI|Server|Connections>-<version>-<platform>-<arch>.tar.gz
with checksums.txt from the same directory, without downloading the bundle.
An explicit version must match the package filename.

Environment:
  TALOS_VERSION             Release version when --version is omitted.
  TALOS_INSTALL_ROOT        Managed installation root.
                            Default: $XDG_DATA_HOME/talos or $HOME/.local/share/talos
  TALOS_BIN_DIR             User command directory. Default: $HOME/.local/bin
  TALOS_RELEASE_BASE_URL    Release URL override for mirrors and testing.
EOF
}

# The bar counts completed stages. Only curl knows how much of the archive arrived.
progress_pid=""
live_progress=0
if [ -t 2 ] && [ "${TERM:-dumb}" != dumb ] && command -v sleep >/dev/null 2>&1; then
  live_progress=1
fi

stop_progress() {
  if [ -n "${progress_pid}" ]; then
    kill "${progress_pid}" 2>/dev/null || true
    wait "${progress_pid}" 2>/dev/null || true
    progress_pid=""
    printf '\r\033[2K' >&2
  fi
}

progress() {
  stop_progress
  if [ "${live_progress}" = 0 ] || [ "${3:-}" = download ]; then
    printf '  %s\n' "$2" >&2
    return
  fi
  percent=$(( $1 * 100 / steps ))
  filled=$(( $1 * 18 / steps ))
  bar="" position=0
  while [ "${position}" -lt 18 ]; do
    if [ "${position}" -lt "${filled}" ]; then bar="${bar}█"; else bar="${bar}─"; fi
    position=$((position + 1))
  done
  if [ -z "${NO_COLOR:-}" ]; then bar="$(printf '\033[1;36m%s\033[0m' "${bar}")"; fi
  printf '  %s  %3d%%  %s' "${bar}" "${percent}" "$2" >&2
  if [ "$1" = "${steps}" ]; then
    printf '\n' >&2
    return
  fi
  (
    tick=0
    while kill -0 "$$" 2>/dev/null; do
      for frame in '◐' '◓' '◑' '◒'; do
        printf '\r  %s  %3d%%  %s  %s  %ss' "${bar}" "${percent}" "$2" "${frame}" "$((tick / 4))" >&2
        sleep 0.25
        tick=$((tick + 1))
      done
    done
  ) </dev/null &
  progress_pid=$!
}

die() {
  stop_progress
  printf '%s: %s\n' "${PROGRAM_NAME}" "$*" >&2
  exit 1
}

cleanup() {
  stop_progress
  if [ -n "${tty_state}" ]; then
    stty "${tty_state}" </dev/tty >/dev/null || true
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
  if [ "${live_progress}" = 1 ] && [ "${output}" = "${archive_path}" ]; then
    set -- -fSL --progress-bar
  else
    set -- -fsSL
  fi
  case "${url}" in
    https://*) curl --proto '=https' --tlsv1.2 "$@" "${url}" -o "${output}" ;;
    file://*) curl "$@" "${url}" -o "${output}" ;;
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
  download_file "${download_base}/checksums.txt" "${checksums_path}"
  progress 0 "Downloading Talos ${product} ${version}" download
  download_file "${download_base}/${asset_name}" "${archive_path}"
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
  if [ "${component}" = server ]; then
    [ -x "${bundle_root}/bin/talos-connections" ] || die "bundle is missing executable bin/talos-connections"
  fi
  if [ "${component}" = server ] || [ "${component}" = connections ]; then
    [ -f "${bundle_root}/webui/index.html" ] || die "bundle is missing webui/index.html"
    [ -s "${bundle_root}/conf/talos-connections.yaml" ] || die "bundle is missing conf/talos-connections.yaml"
  fi
  if [ "${component}" != connections ]; then
    [ -f "${bundle_root}/conf/talos.yaml" ] || die "bundle is missing conf/talos.yaml"
    set -- "${bundle_root}"/conf/migrations/sqlite/*.sql
    [ -f "$1" ] || die "bundle is missing SQLite migrations"
  fi
}

write_bundle_manifest() {
  bundle_root="$1"
  manifest_path="$2"
  (
    cd "${bundle_root}"
    if [ -d webui ]; then
      find bin conf webui -type f -print
    else
      find bin conf -type f -print
    fi | LC_ALL=C sort | while IFS= read -r relative_path; do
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

# curl | sh owns stdin. Read only the interactive steps from the controlling TTY.
open_prompt() {
  require_command stty
  require_command dd
  tty_state="$(stty -g 2>/dev/null </dev/tty)" || die "$1"
  escape="$(printf '\033')"
  enter="$(printf '\r')"
  lf_marker="$(printf '\n.')"
  eof="$(printf '\004')"
  accent="" bold="" reset=""
  if [ "${TERM:-dumb}" != dumb ] && [ -z "${NO_COLOR:-}" ]; then
    accent="${escape}[1;36m"
    bold="${escape}[1m"
    reset="${escape}[0m"
  fi
  stty -echo -icanon -icrnl min 1 time 0 </dev/tty >/dev/null
}

close_prompt() {
  stty "${tty_state}" </dev/tty >/dev/null
  tty_state=""
  printf '\n' >/dev/tty
}

read_key() {
  # Command substitution strips LF. Preserve an empty read separately from Enter.
  key="$(dd bs=1 count=1 2>/dev/null </dev/tty && printf .)" || die "could not read terminal"
  case "${key}" in
    .|"${eof}.") die "installation cancelled" ;;
    "${lf_marker}") key="${enter}" ;;
    *) key="${key%.}" ;;
  esac
}

# Consume a complete CSI or SS3 sequence so arrow keys do not leak bytes.
read_escape() {
  stty min 0 time 2 </dev/tty >/dev/null
  sequence="$(dd bs=1 count=1 2>/dev/null </dev/tty)"
  case "${sequence}" in
    O) sequence="O$(dd bs=1 count=1 2>/dev/null </dev/tty)" ;;
    '[')
      while :; do
        byte="$(dd bs=1 count=1 2>/dev/null </dev/tty)"
        [ -n "${byte}" ] || break
        sequence="${sequence}${byte}"
        case "${byte}" in
          [0123456789]|[" !\"#\$%&'()*+,-./:;<=>?"]) continue ;;
          *) break ;;
        esac
      done
      ;;
  esac
  stty min 1 time 0 </dev/tty >/dev/null
}

draw_choices() {
  tui_mark="  " server_mark="  " connections_mark="  "
  case "${component}" in
    tui) tui_mark="${accent}> " ;;
    server) server_mark="${accent}> " ;;
    connections) connections_mark="${accent}> " ;;
  esac
  printf '  %s1  TUI          %sRun Talos in this terminal\n' "${tui_mark}" "${reset}"
  printf '  %s2  Server       %sRun the Talos Server and WebUI\n' "${server_mark}" "${reset}"
  printf '  %s3  Connections  %sRun the Talos Connections relay server\n' "${connections_mark}" "${reset}"
}

step_component() {
  direction="$1"
  case "${component}:${direction}" in
    tui:next|connections:prev) component=server ;;
    server:next|tui:prev) component=connections ;;
    connections:next|server:prev) component=tui ;;
  esac
}

choose_component() {
  open_prompt "no terminal available; specify --tui, --server, or --connections"
  component=tui
  hint='↑ ↓ Move   Enter Select   1 / 2 / 3 Quick select   q Quit'
  {
    printf '\n  %sTalos%s  /  Install\n\n' "${bold}" "${reset}"
    printf '  What would you like to install?\n\n'
    if [ "${TERM:-dumb}" = dumb ]; then
      draw_choices
      printf '\n  Choose 1, 2, or 3: '
    else
      draw_choices
      printf '\n  %s' "${hint}"
    fi
    while :; do
      read_key
      case "${key}" in
        1) component=tui; break ;;
        2) component=server; break ;;
        3) component=connections; break ;;
        "${enter}") break ;;
        q|Q) die "installation cancelled" ;;
        "${escape}")
          read_escape
          case "${sequence}" in
            '[A'|OA) step_component prev ;;
            '[B'|OB) step_component next ;;
            *) continue ;;
          esac
          if [ "${TERM:-dumb}" != dumb ]; then
            printf '\r\033[4A'
            draw_choices
            printf '\n  %s' "${hint}"
          fi
          ;;
      esac
    done
    if [ "${TERM:-dumb}" != dumb ]; then
      printf '\r\033[4A'
      draw_choices
      printf '\n\033[2K'
    fi
    case "${component}" in
      tui) printf '  %sSelected%s  TUI\n' "${accent}" "${reset}" ;;
      server) printf '  %sSelected%s  Server\n' "${accent}" "${reset}" ;;
      connections) printf '  %sSelected%s  Connections\n' "${accent}" "${reset}" ;;
    esac
  } >/dev/tty
  close_prompt
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --tui|--server|--connections)
      [ -z "${component}" ] || die "choose only one of --tui, --server, or --connections"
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
  server) product=Server; binary=talos-server ;;
  connections) product=Connections; binary=talos-connections ;;
esac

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
steps=4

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
  progress 0 "Finding the latest ${product} release"
  requested_version="$(resolve_latest_version)" \
    || die "could not resolve the latest version from ${release_base_url}"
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
case "${component}" in
  server) install_root="${install_root}/server" ;;
  connections) install_root="${install_root}/connections" ;;
esac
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
  if [ -n "${local_package}" ]; then
    progress 0 "Reading local ${product} package"
  else
    progress 0 "Fetching ${product} release checksums"
  fi
  prepare_release_files
  progress 1 "Verifying SHA-256 checksum"
  verify_release_checksum
fi
already_installed=0
if [ -d "${version_dir}" ]; then
  progress 2 "Checking installed ${product} files"
  validate_installed_bundle "${version_dir}"
  if [ -n "${local_package}" ]; then
    [ "${actual_checksum}" = "${installed_checksum}" ] \
      || die "local package differs from installed release: ${version_name}"
  fi
  already_installed=1
else
  progress 2 "Unpacking ${product} files"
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

progress 3 "Activating ${product}"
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

progress 4 "${product} ready"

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

#!/usr/bin/env bash
set -euo pipefail

TEST_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${TEST_DIR}/service_fixture.sh"
unset TALOS_WORKER_CODE XDG_CONFIG_HOME TALOS_HOME TALOS_RESOURCE_DIR
INSTALLER="${TEST_DIR}/../install.sh"
TEST_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/talos-install-tests.XXXXXX")"
REAL_CURL="$(command -v curl)"
REAL_MV="$(command -v mv)"

cleanup() {
  rm -rf "${TEST_ROOT}"
}
trap cleanup EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

assert_eq() {
  local actual="$1"
  local expected="$2"
  local context="$3"
  [[ "${actual}" == "${expected}" ]] || fail "${context}: expected '${expected}', got '${actual}'"
}

assert_file() {
  local path="$1"
  [[ -f "${path}" ]] || fail "missing file: ${path}"
}

assert_executable() {
  local path="$1"
  [[ -x "${path}" ]] || fail "missing executable: ${path}"
}

sha256_file() {
  local path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${path}" | awk '{print $1}'
  else
    shasum -a 256 "${path}" | awk '{print $1}'
  fi
}

write_mock_uname() {
  local bin_dir="$1"
  mkdir -p "${bin_dir}"
  mock_worker_manager "${bin_dir}"
  cat >"${bin_dir}/uname" <<'EOF'
#!/bin/sh
case "${1:-}" in
  -s) printf '%s\n' "${MOCK_UNAME_S:?}" ;;
  -m) printf '%s\n' "${MOCK_UNAME_M:?}" ;;
  *) exit 2 ;;
esac
EOF
  chmod 755 "${bin_dir}/uname"
}

write_mock_release_curl() {
  local bin_dir="$1"
  cat >"${bin_dir}/curl" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

latest_url="https://fixtures.invalid/releases/latest"
for argument in "$@"; do
  case "${argument}" in
    "${latest_url}")
      printf '%s' "https://fixtures.invalid/releases/tag/v4.0.0"
      exit 0
      ;;
  esac
done

mapped_args=()
for argument in "$@"; do
  case "${argument}" in
    =https) argument="=https,file" ;;
    https://fixtures.invalid/releases/download/*)
      argument="file://${MOCK_RELEASE_ROOT}/${argument#https://fixtures.invalid/releases/}"
      ;;
  esac
  mapped_args+=("${argument}")
done
exec "${REAL_CURL}" "${mapped_args[@]}"
EOF
  chmod 755 "${bin_dir}/curl"
}

write_signal_curl() {
  local bin_dir="$1"
  cat >"${bin_dir}/curl" <<'EOF'
#!/bin/sh
kill -TERM "${PPID}"
exit 0
EOF
  chmod 755 "${bin_dir}/curl"
}

write_failing_current_mv() {
  local bin_dir="$1"
  cat >"${bin_dir}/mv" <<'EOF'
#!/bin/sh
destination=""
for argument in "$@"; do
  destination="${argument}"
done
case "${destination}" in
  */current) exit 73 ;;
esac
exec "${REAL_MV:?}" "$@"
EOF
  chmod 755 "${bin_dir}/mv"
}

write_failing_cleanup_rm() {
  local bin_dir="$1"
  cat >"${bin_dir}/rm" <<'EOF'
#!/bin/sh
exit 74
EOF
  chmod 755 "${bin_dir}/rm"
}

create_release_bundle() {
  local release_root="$1"
  local version="$2"
  local platform="$3"
  local arch="$4"
  local checksum_mode="${5:-valid}"
  local release_dir="${release_root}/download/v${version}"
  local product="${6:-TUI}" binary=talos
  if [[ "${product}" == Worker ]]; then binary=talos-worker; fi
  local staging_dir="${TEST_ROOT}/bundle-${product}-${version}-${platform}-${arch}"
  local asset="Talos-${product}-${version}-${platform}-${arch}.tar.gz"

  mkdir -p "${release_dir}" "${staging_dir}/bin" "${staging_dir}/conf/migrations/sqlite" \
    "${staging_dir}/conf/migrations/postgres"
  cat >"${staging_dir}/bin/${binary}" <<EOF
#!/bin/sh
set -eu
test -f "\${TALOS_RESOURCE_DIR:?}/conf/talos.yaml"
test -f "\${TALOS_RESOURCE_DIR}/conf/migrations/sqlite/001_init.sql"
case "\${TALOS_RESOURCE_DIR}" in
  */current) exit 9 ;;
esac
if [ "\${1:-}" = --setup ]; then
  [ "\$#" = 1 ]
  [ -z "\${TALOS_WORKER_CODE:-}" ]
  IFS= read -r code
  [ -n "\${code}" ] || exit "\${MOCK_SETUP_STATUS:-0}"
  [ "\${code}" = "one_time_code_only_in_stdin_0123456789abcde" ]
  printf 'enrolled %s\\n' "\${TALOS_HOME}"
  exit 0
fi
if [ "${binary}" = talos-worker ]; then
  [ "\$#" = 0 ]
fi
printf '${binary} ${version} ${platform}-${arch}\n'
EOF
  chmod 755 "${staging_dir}/bin/${binary}"
  printf 'gateway:\n  auth: false\n' >"${staging_dir}/conf/talos.yaml"
  printf 'SELECT 1;\n' >"${staging_dir}/conf/migrations/sqlite/001_init.sql"
  printf 'Reserved\n' >"${staging_dir}/conf/migrations/postgres/README.md"
  if [[ "${product}" == Worker && "${platform}" == linux && "${checksum_mode}" != no-sandbox ]]; then
    cp "${staging_dir}/bin/${binary}" "${staging_dir}/bin/talos-linux-sandbox-launcher"
  fi
  tar -czf "${release_dir}/${asset}" -C "${staging_dir}" bin conf

  local checksum
  checksum="$(sha256_file "${release_dir}/${asset}")"
  if [[ "${checksum_mode}" == "invalid" ]]; then
    checksum="$(printf '0%.0s' {1..64})"
  fi
  printf '%s  ./%s\n' "${checksum}" "${asset}" >>"${release_dir}/checksums.txt"
}

run_installer() {
  local case_root="$1"
  local release_root="$2"
  local os="$3"
  local arch="$4"
  local version="$5"
  shift 5
  if [[ "${1:-}" != --worker ]]; then set -- --tui "$@"; fi

  local mock_bin="${case_root}/mock-bin"
  write_mock_uname "${mock_bin}"
  HOME="${case_root}/home" \
    PATH="${mock_bin}:${PATH}" \
    MOCK_UNAME_S="${os}" \
    MOCK_UNAME_M="${arch}" \
    TALOS_INSTALL_ROOT="${case_root}/install" \
    TALOS_BIN_DIR="${case_root}/bin" \
    TALOS_RELEASE_BASE_URL="file://${release_root}" \
    "${INSTALLER}" --version "${version}" "$@"
}

test_installs_linux_amd64_bundle() {
  local case_root="${TEST_ROOT}/linux-amd64"
  local release_root="${case_root}/releases"
  mkdir -p "${case_root}/home/.talos"
  printf 'keep\n' >"${case_root}/home/.talos/sentinel"
  create_release_bundle "${release_root}" "1.2.3" "linux" "amd64"
  create_release_bundle "${release_root}" "1.2.4" "linux" "amd64"

  run_installer "${case_root}" "${release_root}" "Linux" "x86_64" "1.2.3"
  local repeat_output
  repeat_output="$(run_installer "${case_root}" "${release_root}" "Linux" "x86_64" "1.2.3")"
  grep -Fq "Talos TUI 1.2.3 is already installed at" <<<"${repeat_output}" \
    || fail "repeat install did not report the existing version"
  if grep -Fq "Downloading Talos TUI" <<<"${repeat_output}"; then
    fail "repeat install unexpectedly downloaded an immutable version"
  fi

  local version_dir="${case_root}/install/versions/1.2.3-linux-amd64"
  assert_executable "${version_dir}/bin/talos"
  assert_file "${version_dir}/conf/talos.yaml"
  assert_file "${version_dir}/.talos-release-checksum"
  assert_file "${version_dir}/.talos-bundle-manifest"
  assert_file "${case_root}/home/.talos/sentinel"
  [[ ! -e "${case_root}/install/.install-lock" ]] || fail "successful install left its lock"
  assert_eq "$(readlink "${case_root}/install/current")" \
    "versions/1.2.3-linux-amd64" "active Linux version"
  assert_eq "$("${case_root}/bin/talos")" \
    "talos 1.2.3 linux-amd64" "installed Linux launcher"

  run_installer "${case_root}" "${release_root}" "Linux" "x86_64" "1.2.4"
  assert_eq "$(readlink "${case_root}/install/current")" \
    "versions/1.2.4-linux-amd64" "upgraded Linux version"
  assert_eq "$("${case_root}/bin/talos")" \
    "talos 1.2.4 linux-amd64" "upgraded Linux launcher"

  printf 'modified\n' >>"${case_root}/install/versions/1.2.4-linux-amd64/conf/talos.yaml"
  if run_installer "${case_root}" "${release_root}" "Linux" "x86_64" "1.2.4"; then
    fail "modified installed bundle should fail integrity validation"
  fi
  assert_eq "$(readlink "${case_root}/install/current")" \
    "versions/1.2.4-linux-amd64" "active version after integrity failure"
}

test_maps_remaining_target_aliases() {
  local linux_root="${TEST_ROOT}/linux-arm64"
  local linux_releases="${linux_root}/releases"
  create_release_bundle "${linux_releases}" "3.0.0" "linux" "arm64"
  run_installer "${linux_root}" "${linux_releases}" "Linux" "aarch64" "3.0.0"
  assert_eq "$("${linux_root}/bin/talos")" \
    "talos 3.0.0 linux-arm64" "installed Linux ARM64 launcher"

  local macos_root="${TEST_ROOT}/macos-amd64"
  local macos_releases="${macos_root}/releases"
  create_release_bundle "${macos_releases}" "3.0.0" "macos" "amd64"
  run_installer "${macos_root}" "${macos_releases}" "Darwin" "x86_64" "3.0.0"
  assert_eq "$("${macos_root}/bin/talos")" \
    "talos 3.0.0 macos-amd64" "installed macOS AMD64 launcher"
}

test_installs_macos_arm64_bundle() {
  local case_root="${TEST_ROOT}/macos-arm64"
  local release_root="${case_root}/releases"
  create_release_bundle "${release_root}" "2.0.0" "macos" "arm64"

  run_installer "${case_root}" "${release_root}" "Darwin" "arm64" "v2.0.0"

  assert_eq "$(readlink "${case_root}/install/current")" \
    "versions/2.0.0-macos-arm64" "active macOS version"
  assert_eq "$("${case_root}/bin/talos")" \
    "talos 2.0.0 macos-arm64" "installed macOS launcher"
}

test_checksum_failure_preserves_current_version() {
  local case_root="${TEST_ROOT}/checksum"
  local release_root="${case_root}/releases"
  create_release_bundle "${release_root}" "1.0.0" "linux" "amd64"
  create_release_bundle "${release_root}" "1.1.0" "linux" "amd64" "invalid"
  run_installer "${case_root}" "${release_root}" "Linux" "amd64" "1.0.0"

  if run_installer "${case_root}" "${release_root}" "Linux" "amd64" "1.1.0"; then
    fail "checksum mismatch should fail"
  fi

  assert_eq "$(readlink "${case_root}/install/current")" \
    "versions/1.0.0-linux-amd64" "current version after checksum failure"
  assert_eq "$("${case_root}/bin/talos")" \
    "talos 1.0.0 linux-amd64" "launcher after checksum failure"
}

test_installs_latest_release_by_default() {
  local case_root="${TEST_ROOT}/latest"
  local release_root="${case_root}/releases"
  local mock_bin="${case_root}/mock-bin"
  create_release_bundle "${release_root}" "4.0.0" "linux" "amd64"
  write_mock_uname "${mock_bin}"
  write_mock_release_curl "${mock_bin}"

  HOME="${case_root}/home" \
    PATH="${mock_bin}:${PATH}" \
    MOCK_UNAME_S="Linux" \
    MOCK_UNAME_M="x86_64" \
    MOCK_RELEASE_ROOT="${release_root}" \
    REAL_CURL="${REAL_CURL}" \
    TALOS_INSTALL_ROOT="${case_root}/install" \
    TALOS_BIN_DIR="${case_root}/bin" \
    TALOS_RELEASE_BASE_URL="https://fixtures.invalid/releases" \
    "${INSTALLER}" --tui

  create_release_bundle "${release_root}" 4.0.0 linux amd64 valid Worker
  HOME="${case_root}/home" \
    PATH="${mock_bin}:${PATH}" \
    MOCK_UNAME_S="Linux" \
    MOCK_UNAME_M="x86_64" \
    MOCK_RELEASE_ROOT="${release_root}" \
    REAL_CURL="${REAL_CURL}" \
    TALOS_INSTALL_ROOT="${case_root}/install" \
    TALOS_BIN_DIR="${case_root}/bin" \
    TALOS_RELEASE_BASE_URL="https://fixtures.invalid/releases" \
    sh -s -- --worker <"${INSTALLER}"

  assert_eq "$("${case_root}/bin/talos-worker")" \
    "talos-worker 4.0.0 linux-amd64" "latest Worker via stdin"
  assert_eq "$("${case_root}/bin/talos")" \
    "talos 4.0.0 linux-amd64" "latest release launcher"
}

test_rejects_unsupported_platform() {
  local case_root="${TEST_ROOT}/unsupported"
  local release_root="${case_root}/releases"
  mkdir -p "${release_root}"

  if run_installer "${case_root}" "${release_root}" "FreeBSD" "amd64" "1.0.0"; then
    fail "unsupported platform should fail"
  fi
  [[ ! -e "${case_root}/install/current" ]] || fail "unsupported platform changed current"
}

test_rejects_active_install_lock() {
  local case_root="${TEST_ROOT}/active-lock"
  local release_root="${case_root}/releases"
  create_release_bundle "${release_root}" "5.0.0" "linux" "amd64"
  mkdir -p "${case_root}/install/.install-lock"

  if run_installer "${case_root}" "${release_root}" "Linux" "amd64" "5.0.0"; then
    fail "active installer lock should reject a concurrent installation"
  fi
  [[ ! -e "${case_root}/install/current" ]] || fail "locked installation changed current"
}

test_rejects_relative_install_paths() {
  local case_root="${TEST_ROOT}/relative-paths"
  local mock_bin="${case_root}/mock-bin"
  mkdir -p "${case_root}/home" "${case_root}/releases"
  write_mock_uname "${mock_bin}"

  if (
    cd "${case_root}"
    HOME="${case_root}/home" \
      PATH="${mock_bin}:${PATH}" \
      MOCK_UNAME_S="Linux" \
      MOCK_UNAME_M="amd64" \
      TALOS_INSTALL_ROOT="install" \
      TALOS_BIN_DIR="bin" \
      TALOS_RELEASE_BASE_URL="file://${case_root}/releases" \
      "${INSTALLER}" --tui --version "5.0.0"
  ); then
    fail "relative installation paths should fail"
  fi
  [[ ! -e "${case_root}/install" ]] || fail "relative path validation created an install root"
}

test_cleanup_failure_still_releases_lock() {
  local case_root="${TEST_ROOT}/cleanup-failure"
  local mock_bin="${case_root}/mock-bin"
  mkdir -p "${case_root}/home" "${case_root}/releases" "${case_root}/tmp"
  write_mock_uname "${mock_bin}"
  write_failing_cleanup_rm "${mock_bin}"

  if HOME="${case_root}/home" \
    PATH="${mock_bin}:${PATH}" \
    TMPDIR="${case_root}/tmp" \
    MOCK_UNAME_S="Linux" \
    MOCK_UNAME_M="amd64" \
    TALOS_INSTALL_ROOT="${case_root}/install" \
    TALOS_BIN_DIR="${case_root}/bin" \
    TALOS_RELEASE_BASE_URL="file://${case_root}/releases" \
    "${INSTALLER}" --tui --version "5.0.0" >/dev/null 2>&1; then
    fail "missing release fixture should fail"
  fi
  [[ ! -e "${case_root}/install/.install-lock" ]] \
    || fail "cleanup failure prevented lock release"
}

test_signal_exits_without_installing() {
  local case_root="${TEST_ROOT}/signal"
  local mock_bin="${case_root}/mock-bin"
  mkdir -p "${case_root}/home"
  write_mock_uname "${mock_bin}"
  write_signal_curl "${mock_bin}"

  set +e
  HOME="${case_root}/home" \
    PATH="${mock_bin}:${PATH}" \
    MOCK_UNAME_S="Linux" \
    MOCK_UNAME_M="amd64" \
    TALOS_INSTALL_ROOT="${case_root}/install" \
    TALOS_BIN_DIR="${case_root}/bin" \
    TALOS_RELEASE_BASE_URL="file://${case_root}/releases" \
    "${INSTALLER}" --tui --version "5.0.0" >/dev/null 2>&1
  local status=$?
  set -e

  assert_eq "${status}" "143" "TERM exit status"
  [[ ! -e "${case_root}/bin/talos" ]] || fail "signalled installation exposed a command"
  [[ ! -e "${case_root}/install/.install-lock" ]] || fail "signalled installation left its lock"
}

test_activation_failure_does_not_expose_command() {
  local case_root="${TEST_ROOT}/activation-failure"
  local release_root="${case_root}/releases"
  local mock_bin="${case_root}/mock-bin"
  create_release_bundle "${release_root}" "6.0.0" "linux" "amd64"
  write_mock_uname "${mock_bin}"
  write_failing_current_mv "${mock_bin}"

  if HOME="${case_root}/home" \
    PATH="${mock_bin}:${PATH}" \
    MOCK_UNAME_S="Linux" \
    MOCK_UNAME_M="amd64" \
    REAL_MV="${REAL_MV}" \
    TALOS_INSTALL_ROOT="${case_root}/install" \
    TALOS_BIN_DIR="${case_root}/bin" \
    TALOS_RELEASE_BASE_URL="file://${release_root}" \
    "${INSTALLER}" --tui --version "6.0.0"; then
    fail "current activation failure should fail installation"
  fi
  [[ ! -e "${case_root}/bin/talos" ]] || fail "failed activation exposed a command"
  [[ ! -e "${case_root}/install/.install-lock" ]] || fail "failed activation left its lock"
}

run_local_installer() {
  local case_root="$1"
  local package_path="$2"
  shift 2
  local mock_bin="${case_root}/offline-bin"
  local tool
  write_mock_uname "${mock_bin}"
  # An isolated PATH makes a curl dependency or accidental network lookup fail.
  for tool in sh tar gzip mktemp awk tr find sort cmp cat grep mkdir rmdir rm mv ln chmod readlink dirname cp; do
    ln -sf "$(command -v "${tool}")" "${mock_bin}/${tool}"
  done
  if command -v sha256sum >/dev/null 2>&1; then
    ln -sf "$(command -v sha256sum)" "${mock_bin}/sha256sum"
  else
    ln -sf "$(command -v shasum)" "${mock_bin}/shasum"
  fi
  HOME="${case_root}/home" PATH="${mock_bin}" \
    MOCK_UNAME_S=Linux MOCK_UNAME_M=aarch64 \
    TALOS_INSTALL_ROOT="${case_root}/install" TALOS_BIN_DIR="${case_root}/bin" \
    TALOS_VERSION='' TALOS_RELEASE_BASE_URL=https://must-not-be-contacted.invalid/releases \
    "${INSTALLER}" --tui --package "${package_path}" "$@"
}

test_local_install_without_curl_and_repeat_integrity() {
  local case_root="${TEST_ROOT}/local install"
  local release_root="${case_root}/release files"
  local package_path="${release_root}/download/v1.2.3/Talos-TUI-1.2.3-linux-arm64.tar.gz"
  local repeat_output
  create_release_bundle "${release_root}" 1.2.3 linux arm64
  run_local_installer "${case_root}" "${package_path}"
  assert_eq "$("${case_root}/bin/talos")" "talos 1.2.3 linux-arm64" "local launcher"
  repeat_output="$(run_local_installer "${case_root}" "${package_path}" --version v1.2.3)"
  grep -Fq 'is already installed' <<<"${repeat_output}" || fail "local repeat was not idempotent"

  printf 'corrupt\n' >>"${package_path}"
  if run_local_installer "${case_root}" "${package_path}"; then
    fail "local repeat must verify the supplied archive checksum"
  fi
  printf '%s  ./%s\n' "$(sha256_file "${package_path}")" "${package_path##*/}" \
    >"$(dirname "${package_path}")/checksums.txt"
  if run_local_installer "${case_root}" "${package_path}"; then
    fail "same-version local package replacement must fail even with a matching checksum"
  fi
  assert_eq "$(readlink "${case_root}/install/current")" "versions/1.2.3-linux-arm64" \
    "current after rejected local replacement"
  assert_eq "$("${case_root}/bin/talos")" "talos 1.2.3 linux-arm64" "preserved local launcher"
  [[ ! -e "${case_root}/install/.install-lock" ]] || fail "local rejection left the install lock"
}

test_local_package_input_validation() {
  local case_root="${TEST_ROOT}/local-input"
  local release_root="${case_root}/releases"
  local package_dir="${release_root}/download/v2.0.0"
  local package_path="${package_dir}/Talos-TUI-2.0.0-linux-arm64.tar.gz"
  create_release_bundle "${release_root}" 2.0.0 linux arm64
  if run_local_installer "${case_root}" "${package_path}" --version 3.0.0; then
    fail "local package version mismatch must fail"
  fi
  create_release_bundle "${release_root}" 2.0.0 linux amd64
  if run_local_installer "${case_root}" "${package_dir}/Talos-TUI-2.0.0-linux-amd64.tar.gz"; then
    fail "local package architecture mismatch must fail"
  fi
  rm "${package_dir}/checksums.txt"
  if run_local_installer "${case_root}" "${package_path}"; then
    fail "local installation without checksums.txt must fail"
  fi
  if run_local_installer "${case_root}" "${package_dir}/missing.tar.gz"; then
    fail "missing local package must fail"
  fi
  [[ ! -e "${case_root}/install/current" ]] || fail "invalid local input activated a release"

  create_release_bundle "${release_root}" 2.0.0 linux arm64
  (
    cd "${case_root}"
    run_local_installer "${case_root}" 'releases/download/v2.0.0/Talos-TUI-2.0.0-linux-arm64.tar.gz'
  )
  assert_eq "$("${case_root}/bin/talos")" "talos 2.0.0 linux-arm64" "relative local package path"
}

test_independent_worker_install() {
  local root="${TEST_ROOT}/worker" version
  local releases="${root}/releases"
  for version in 1.0.0 1.0.1; do
    create_release_bundle "${releases}" "${version}" linux amd64 valid Worker
    create_release_bundle "${releases}" "${version}" linux amd64
  done
  run_installer "${root}" "${releases}" Linux amd64 1.0.0 --worker
  [[ ! -e "${root}/bin/talos" && ! -e "${root}/install/current" ]] || fail "Worker installed TUI"
  run_installer "${root}" "${releases}" Linux amd64 1.0.0
  local package="${releases}/download/v1.0.1/Talos-Worker-1.0.1-linux-amd64.tar.gz"
  if run_installer "${root}" "${releases}" Linux amd64 1.0.1 --package "${package}"; then
    fail "TUI accepted a Worker archive"
  fi
  run_installer "${root}" "${releases}" Linux amd64 1.0.1 --worker --package "${package}"
  assert_eq "$("${root}/bin/talos")" "talos 1.0.0 linux-amd64" "TUI after Worker upgrade"
  assert_eq "$("${root}/bin/talos-worker")" "talos-worker 1.0.1 linux-amd64" "Worker local upgrade"
  run_installer "${root}" "${releases}" Linux amd64 1.0.1
  assert_eq "$("${root}/bin/talos-worker")" "talos-worker 1.0.1 linux-amd64" "Worker after TUI upgrade"
  create_release_bundle "${releases}" 1.0.2 linux amd64 invalid Worker
  create_release_bundle "${releases}" 1.0.3 linux amd64 no-sandbox Worker
  for version in 1.0.2 1.0.3; do
    if run_installer "${root}" "${releases}" Linux amd64 "${version}" --worker; then
      fail "invalid Worker archive accepted"
    fi
  done
  if run_installer "${root}" "${releases}" Linux amd64 1.0.0 --worker --tui; then
    fail "conflicting component flags accepted"
  fi
  assert_eq "$("${root}/bin/talos-worker")" "talos-worker 1.0.1 linux-amd64" "Worker after failed upgrade"
  assert_eq "$("${root}/bin/talos")" "talos 1.0.1 linux-amd64" "TUI after failed upgrade"
}

test_worker_enrollment() {
  local root="${TEST_ROOT}/enrollment"
  local code=one_time_code_only_in_stdin_0123456789abcde
  local mock_bin="${root}/mock-bin"
  local releases="${root}/releases"
  create_release_bundle "${releases}" 4.0.0 linux amd64
  create_release_bundle "${releases}" 4.0.0 linux amd64 valid Worker
  write_mock_uname "${mock_bin}"
  write_mock_release_curl "${mock_bin}"
  (
    unset TALOS_HOME
    export HOME="${root}/home" PATH="${mock_bin}:${PATH}" MOCK_UNAME_S=Linux MOCK_UNAME_M=x86_64
    export MOCK_RELEASE_ROOT="${releases}" REAL_CURL TALOS_RELEASE_BASE_URL="https://fixtures.invalid/releases"
    export TALOS_INSTALL_ROOT="${root}/install" TALOS_BIN_DIR="${root}/bin"
    if TALOS_WORKER_CODE=invalid sh -s -- --worker <"${INSTALLER}"; then
      fail "bad one-time code accepted"
    fi
    if TALOS_WORKER_CODE="${code}" sh -s -- --tui <"${INSTALLER}"; then
      fail "TUI accepted enrollment"
    fi
    if TALOS_BIN_DIR="${root}/bin:." TALOS_WORKER_CODE="${code}" sh -s -- --worker <"${INSTALLER}"; then
      fail "accepted a PATH separator in the Worker bin directory"
    fi
    [[ ! -e "${root}/bin" ]] || fail "invalid arguments installed commands"
    cat "${INSTALLER}" | TALOS_WORKER_CODE="${code}" sh -s -- --worker >"${root}/output" 2>&1
    grep -Fq "enrolled ${HOME}/.talos-worker" "${root}/output"
    local unit="${HOME}/.config/systemd/user/talos-worker.service"
    grep -Fxq 'Restart=always' "${unit}"
    grep -Fq "Environment=\"PATH=${TALOS_BIN_DIR}:${HOME}/.local/bin:${HOME}/bin:${HOME}/.cargo/bin:/usr/local/bin:/usr/bin:/bin" "${unit}"
    grep -Fxq "ExecStart=:/bin/sh \"${TALOS_INSTALL_ROOT}/worker/launcher/talos-worker\"" "${unit}"
    grep -Fxq 'systemctl --user enable talos-worker.service' "${mock_bin}/calls"
    if grep -Fq "${code}" "${root}/output" "${unit}"; then fail "installer leaked code"; fi
    if MOCK_SETUP_STATUS=1 MOCK_LINGER=no sh -s -- --worker <"${INSTALLER}"; then
      fail "service installed after setup failure"
    fi
    if grep -Fq 'enable-linger' "${mock_bin}/calls"; then fail "failed setup enabled linger"; fi
    MOCK_SETUP_STATUS=3 python3 "${TEST_DIR}/interactive_install.py" "${INSTALLER}" "${code}"
    if TALOS_HOME="${root}/explicit" TALOS_WORKER_CODE="${code}" sh -s -- --worker <"${INSTALLER}" >"${root}/output" 2>&1; then
      fail "existing Worker allowed a different identity"
    fi
    grep -Fq 'different TALOS_HOME' "${root}/output"
    if grep -Fq 'enrolled ' "${root}/output"; then fail "changed identity consumed a code"; fi
  )
}

test_worker_service_upgrade() (
  local platform="$1" os="$2" service="$3"
  local root="${TEST_ROOT}/upgrade-${platform}"
  local releases="${root}/releases" mock="${root}/mock-bin" file="${root}/home/${service}"
  local version
  export TALOS_HOME="${root}/custom & 100% <worker>"
  for version in 1.0.0 1.0.1; do
    create_release_bundle "${releases}" "${version}" "${platform}" amd64 valid Worker
  done
  install_version() {
    run_installer "${root}" "${releases}" "${os}" amd64 "$1" --worker
  }
  install_version 1.0.0
  cp "${file}" "${root}/original"
  if (unset TALOS_HOME; install_version 1.0.1) >"${root}/output" 2>&1; then
    fail "missing custom TALOS_HOME allowed a different identity"
  fi
  grep -Fq 'different TALOS_HOME' "${root}/output"
  cmp "${file}" "${root}/original"
  assert_eq "$("${root}/bin/talos-worker")" "talos-worker 1.0.0 ${platform}-amd64" "Worker after home mismatch"
  if [[ "${platform}" == macos ]]; then
    python3 - "${file}" "${root}" <<'PYTHON'
import plistlib
import sys

_, plist, root = sys.argv
with open(plist, "rb") as service:
    config = plistlib.load(service)
assert config["ProgramArguments"] == [f"{root}/install/worker/launcher/talos-worker"]
path = config["EnvironmentVariables"]["PATH"]
assert path == (
    f"{root}/bin:{root}/home/.local/bin:{root}/home/bin:{root}/home/.cargo/bin:"
    "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
), path
PYTHON
    if MOCK_BOOTOUT_STATUS=1 install_version 1.0.1; then fail "hard bootout error ignored"; fi
    assert_file "${mock}/loaded"
    echo 1 >"${mock}/bootstrap-error"
    if install_version 1.0.1; then fail "hard bootstrap error ignored"; fi
    assert_file "${mock}/loaded"
    cmp "${file}" "${root}/original"
    assert_eq "$("${root}/bin/talos-worker")" "talos-worker 1.0.0 macos-amd64" "Worker after failed service upgrade"
    echo 5 >"${mock}/bootstrap-error"
    MOCK_BOOTOUT_STATUS=36 install_version 1.0.1
    echo 37 >"${mock}/bootstrap-error"
    install_version 1.0.1
    assert_file "${mock}/loaded"
  else
    touch "${mock}/restart-error"
    if install_version 1.0.1; then fail "systemd restart error ignored"; fi
    cmp "${file}" "${root}/original"
    assert_eq "$("${root}/bin/talos-worker")" "talos-worker 1.0.0 linux-amd64" "Worker after failed service upgrade"
    install_version 1.0.1
  fi
  assert_eq "$("${root}/bin/talos-worker")" "talos-worker 1.0.1 ${platform}-amd64" "Worker after successful upgrade"
)

test_worker_service_upgrade linux Linux .config/systemd/user/talos-worker.service
test_worker_service_upgrade macos Darwin Library/LaunchAgents/love.talos.worker.plist
test_worker_enrollment
test_independent_worker_install
test_installs_linux_amd64_bundle
test_installs_macos_arm64_bundle
test_maps_remaining_target_aliases
test_checksum_failure_preserves_current_version
test_installs_latest_release_by_default
test_rejects_unsupported_platform
test_rejects_active_install_lock
test_rejects_relative_install_paths
test_cleanup_failure_still_releases_lock
test_signal_exits_without_installing
test_activation_failure_does_not_expose_command
test_local_install_without_curl_and_repeat_integrity
test_local_package_input_validation

echo "Talos installer tests passed."

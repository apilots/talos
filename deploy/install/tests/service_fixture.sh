#!/usr/bin/env bash
# CI runs inside containers or hosted sessions without a private service manager.
# Keep real setup and package validation, but record service calls in the test root.
mock_worker_manager() {
  local dir="$1"
  mkdir -p "${dir}"
  cat >"${dir}/id" <<'SCRIPT'
#!/bin/sh
[ "$1" = -u ] && echo 1001
SCRIPT
  cat >"${dir}/loginctl" <<'SCRIPT'
#!/bin/sh
case "$1" in
  show-user) echo "${MOCK_LINGER:-yes}" ;;
  *) echo "$*" >>"${0%/*}/calls" ;;
esac
SCRIPT
  cat >"${dir}/systemctl" <<'SCRIPT'
#!/bin/sh
set -eu
[ -z "${TALOS_WORKER_CODE:-}" ]
printf '%s %s\n' "${0##*/}" "$*" >>"${0%/*}/calls"
if [ "$2" = restart ] && [ -f "${0%/*}/restart-error" ]; then
  rm "${0%/*}/restart-error"
  exit 1
fi
SCRIPT
  cat >"${dir}/launchctl" <<'SCRIPT'
#!/bin/sh
set -eu
[ -z "${TALOS_WORKER_CODE:-}" ]
dir="${0%/*}"
printf 'launchctl %s\n' "$*" >>"${dir}/calls"
case "$1" in
  print)
    [ "$2" = gui/1001 ] && exit 0
    if [ -f "${dir}/stopping" ]; then
      rm "${dir}/stopping" "${dir}/loaded"
      exit 0
    fi
    test -f "${dir}/loaded" ;;
  bootout)
    case "${MOCK_BOOTOUT_STATUS:-0}" in
      0) rm "${dir}/loaded" ;;
      36) touch "${dir}/stopping"; exit 36 ;;
      *) exit "${MOCK_BOOTOUT_STATUS}" ;;
    esac ;;
  bootstrap)
    [ ! -f "${dir}/stopping" ] || exit 1
    if [ -f "${dir}/bootstrap-error" ]; then
      status="$(cat "${dir}/bootstrap-error")"
      rm "${dir}/bootstrap-error"
      exit "${status}"
    fi
    touch "${dir}/loaded" ;;
esac
SCRIPT
  chmod 755 "${dir}"/{id,loginctl,systemctl,launchctl}
}

install_fixture_worker() (
  local root="$1" installer="$2" version="$3"
  export HOME="${root}/home" TALOS_HOME="${root}/fixture-worker" XDG_CONFIG_HOME="${root}/home/.config"
  unset TALOS_CONFIG TALOS_WORKER_CODE
  mock_worker_manager "${root}/manager"
  mkdir -p "${TALOS_HOME}/conf"
  echo test-only >"${TALOS_HOME}/conf/test.credential"
  chmod 600 "${TALOS_HOME}/conf/test.credential"
  cat >"${TALOS_HOME}/conf/talos.yaml" <<CONFIG
agent_node:
  runner:
    transport: outbound
    node_id: '00000000-0000-4000-8000-000000000001'
    control_plane_endpoint: 'https://127.0.0.1:443'
    credential_file: '${TALOS_HOME}/conf/test.credential'
CONFIG
  PATH="${root}/manager:${PATH}" "${installer}" --worker --version "${version}"
  if [[ "$(uname -s)" == Linux ]]; then
    grep -Fxq 'systemctl --user restart talos-worker.service' "${root}/manager/calls"
    grep -Fxq 'Restart=always' "${XDG_CONFIG_HOME}/systemd/user/talos-worker.service"
  else
    grep -Fq 'launchctl bootstrap gui/1001 ' "${root}/manager/calls"
    plutil -lint "${HOME}/Library/LaunchAgents/love.talos.worker.plist"
  fi
)

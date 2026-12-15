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
SCRIPT
  cp "${dir}/systemctl" "${dir}/launchctl"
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

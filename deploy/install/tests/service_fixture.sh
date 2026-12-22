#!/usr/bin/env bash
# Shared non-privileged fixture helpers for Talos release bundle installation tests.

install_fixture_connections() (
  local root="$1" installer="$2" version="$3"
  export HOME="${root}/home" XDG_CONFIG_HOME="${root}/home/.config"
  unset TALOS_CONFIG
  "${installer}" --connections --version "${version}"
  [[ -L "${TALOS_BIN_DIR}/talos-connections" ]]
  [[ -f "${TALOS_INSTALL_ROOT}/connections/current/webui/index.html" ]]
)

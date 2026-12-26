#!/usr/bin/env bash
set -euo pipefail

TALOS_E2E_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "${TALOS_E2E_DIR}/.." && pwd)"
TALOS_RS_DIR="${REPO_ROOT}/talos-rs"
TALOS_APP_DIR="${REPO_ROOT}/talos-app"
export TALOS_RESOURCE_DIR="${REPO_ROOT}"
PORT="${TALOS_TEST_PORT:-8080}"
HEALTH_URL="http://127.0.0.1:${PORT}/health"
GATEWAY_URL="http://127.0.0.1:${PORT}"
REPORT_ROOT="${TALOS_E2E_DIR}/reports"
SCENARIO_REPORT_DIR="${TALOS_SCENARIO_REPORT_DIR:-${REPORT_ROOT}/manual}"
SERVER_LOG="${SCENARIO_REPORT_DIR}/server.log"
export TALOS_E2E_TMP_ROOT="${TALOS_E2E_TMP_ROOT:-${TALOS_E2E_DIR}/.tmp}"
E2E_TMP_ROOT="${TALOS_E2E_TMP_ROOT}"

scenario_report_path() {
  local name="$1"
  mkdir -p "${SCENARIO_REPORT_DIR}"
  printf '%s/%s\n' "${SCENARIO_REPORT_DIR}" "${name}"
}

make_e2e_temp_dir() {
  local prefix="$1"
  mkdir -p "${E2E_TMP_ROOT}"
  mktemp -d "${E2E_TMP_ROOT}/${prefix}.XXXXXX"
}

cleanup_e2e_temp_dir() {
  local directory="$1"
  # The case runner reads Profile usage before removing its private temp root.
  if [[ -n "${TALOS_E2E_CASE_ID:-}" && -n "${TALOS_E2E_RESOURCE_ROOT:-}" &&
        "${directory}" == "${E2E_TMP_ROOT}/"* ]]; then
    return 0
  fi
  rm -rf -- "${directory}"
}

find_listening_pid() {
  if ! command -v lsof >/dev/null 2>&1; then
    return 0
  fi

  lsof -t -nP -iTCP:"${PORT}" -sTCP:LISTEN | head -n 1 || true
}

wait_for_port_release() {
  local max_retry="${1:-30}"
  local retry=0
  while (( retry < max_retry )); do
    local existing_pid
    existing_pid="$(find_listening_pid)"
    if [[ -z "${existing_pid}" ]]; then
      return 0
    fi
    retry=$((retry + 1))
    sleep 1
  done
  return 1
}

terminate_pid() {
  local pid="$1"
  local signal="${2:-TERM}"

  if [[ -z "${pid}" ]]; then
    return 0
  fi
  if ! kill -0 "${pid}" >/dev/null 2>&1; then
    return 0
  fi

  kill "-${signal}" "${pid}" >/dev/null 2>&1 || true
}

cleanup_stale_server() {
  local existing_pid
  existing_pid="$(find_listening_pid)"
  if [[ -z "${existing_pid}" ]]; then
    return 0
  fi

  echo "Port ${PORT} is already in use by PID ${existing_pid}; refusing to stop a process not owned by this case." >&2
  return 1
}

load_env() {
  if [[ -f "${REPO_ROOT}/.env" ]]; then
    set -a
    # shellcheck disable=SC1090
    source "${REPO_ROOT}/.env"
    set +a
  fi
}

is_e2e_mock_case() {
  [[ "${TALOS_E2E_CASE_MODEL_MODE:-}" == "mock" ]]
}

_query_e2e_models_json() {
  local source_kind="$1"
  local mode="$2"
  local models_json="$3"
  local target_arg="${4:-}"

  MODELS_JSON="${models_json}" \
  SOURCE_KIND="${source_kind}" \
  QUERY_MODE="${mode}" \
  PREFERRED_MODELS="${TALOS_E2E_PREFERRED_MODELS:-deepseek-flash}" \
  TARGET_MODEL_ID="${target_arg}" \
  python3 - <<'PY'
import json
import os

try:
    payload = json.loads(os.environ.get("MODELS_JSON", ""))
except Exception:
    print("")
    raise SystemExit(0)

if os.environ["SOURCE_KIND"] == "api":
    if not (isinstance(payload, dict) and payload.get("status") == "success" and isinstance(payload.get("data"), dict)):
        print("")
        raise SystemExit(0)
    models = payload["data"].get("models")
else:
    models = payload.get("models") if isinstance(payload, dict) else payload

if not isinstance(models, list):
    print("")
    raise SystemExit(0)

if os.environ["QUERY_MODE"] == "provider":
    model_id = os.environ.get("TARGET_MODEL_ID", "")
    for item in models:
        if isinstance(item, dict) and item.get("id") == model_id:
            print(item.get("provider", ""))
            raise SystemExit(0)
    print("")
    raise SystemExit(0)

ids = [
    item.get("id")
    for item in models
    if isinstance(item, dict) and isinstance(item.get("id"), str) and item.get("id")
]
available = set(ids)
for model in (m.strip() for m in os.environ.get("PREFERRED_MODELS", "").split(",")):
    if model and model in available:
        print(model)
        raise SystemExit(0)
print(ids[0] if ids else "")
PY
}

select_e2e_model_from_json() {
  _query_e2e_models_json "api" "select" "$1"
}

select_e2e_model_provider_from_json() {
  _query_e2e_models_json "api" "provider" "$1" "$2"
}

select_e2e_model_from_cli_json() {
  _query_e2e_models_json "cli" "select" "$1"
}

select_e2e_model_provider_from_cli_json() {
  _query_e2e_models_json "cli" "provider" "$1" "$2"
}

default_talos_home() {
  local scenario_name="${TALOS_SCENARIO_NAME:-manual}"
  local safe_name
  safe_name="$(printf '%s' "${scenario_name}" | sed 's#[^A-Za-z0-9_.-]#-#g')"
  printf '%s/homes/%s\n' "${E2E_TMP_ROOT}" "${safe_name}"
}

prepare_talos_home() {
  local using_default_home=0
  local test_home="${TALOS_HOME:-}"
  local config_src="${TALOS_TEST_CONFIG_TEMPLATE:-${REPO_ROOT}/conf/talos-dev.yaml}"
  local env_src="${TALOS_TEST_ENV_TEMPLATE:-${REPO_ROOT}/.env}"

  if [[ -z "${test_home}" ]]; then
    using_default_home=1
    test_home="$(default_talos_home)"
  fi

  if [[ "${test_home}" == "${HOME}/.talos" ]]; then
    echo "Refusing to use default user Talos home for e2e: ${test_home}" >&2
    exit 1
  fi

  export TALOS_HOME="${test_home}"
  if [[ "${using_default_home}" == "1" ]]; then
    rm -rf "${test_home}"
  fi

  local config_dst="${test_home}/conf/talos.yaml"
  local env_dst="${test_home}/.env"
  mkdir -p "${test_home}/conf" "${test_home}/logs" "${test_home}/data"
  if is_e2e_mock_case; then
    unset TALOS_CONFIG
    while IFS= read -r llm_var; do
      unset "${llm_var}"
    done < <(compgen -e TALOS_LLM_ || true)
  fi

  cp "${config_src}" "${config_dst}"
  if [[ -f "${env_src}" ]]; then
    if [[ "${TALOS_E2E_MODEL_MODE:-mock}" != "live" ]]; then
      # Strip inherited model overrides/credentials from copied .env in default mock mode.
      grep -Ev '^[[:space:]]*(export[[:space:]]+)?(TALOS_LLM_[^=]*|TALOS_CONFIG)=' "${env_src}" >"${env_dst}" || true
    else
      cp "${env_src}" "${env_dst}"
    fi
  else
    : >"${env_dst}"
  fi
  chmod 600 "${env_dst}"
  apply_test_config_overrides "${config_dst}"
}

apply_test_config_overrides() {
  local config_path="$1"

CONFIG_PATH="${config_path}" python3 - <<'PY'
import os
import json
from pathlib import Path

config_path = Path(os.environ["CONFIG_PATH"])
talos_home = Path(os.environ["TALOS_HOME"])
text = config_path.read_text()

def replace_section_path_value(content: str, path: tuple[str, ...], value: str) -> str:
    *sections, key = path
    lines = content.splitlines(keepends=True)
    depth = 0
    for index, line in enumerate(lines):
        stripped = line.strip()
        if not stripped:
            continue
        indent = len(line) - len(line.lstrip(" "))
        expected_indent = depth * 2
        if indent < expected_indent:
            if depth == len(sections):
                break
            depth = min(depth, indent // 2)
            expected_indent = depth * 2
        if depth < len(sections) and indent == expected_indent and stripped == f"{sections[depth]}:":
            depth += 1
        elif depth == len(sections) and indent == expected_indent and line.startswith(f"{' ' * expected_indent}{key}:"):
            newline = "\n" if line.endswith("\n") else ""
            lines[index] = f"{' ' * expected_indent}{key}: {value}{newline}"
            return "".join(lines)
    raise SystemExit(f"missing config key: {'.'.join(path)}")

def add_e2e_skill_root(content: str, talos_home: Path) -> str:
    root_path = str(talos_home / "agents-skills")
    if root_path in content:
        return content

    def root_entry(sequence_indent: int) -> str:
        item_indent = " " * sequence_indent
        field_indent = " " * (sequence_indent + 2)
        return (
            f"{item_indent}- kind: skill\n"
            f"{field_indent}path: {json.dumps(root_path)}\n"
            f"{field_indent}read_only: true\n"
        )

    plugins_marker = "    plugins:\n"
    roots_marker = "      roots:\n"

    def block_end(block_start: int, child_indent: int) -> int:
        cursor = block_start
        for line in content[block_start:].splitlines(keepends=True):
            stripped = line.strip()
            indent = len(line) - len(line.lstrip(" "))
            if stripped and indent < child_indent:
                return cursor
            cursor += len(line)
        return len(content)

    plugins_start = content.find(plugins_marker)
    if plugins_start >= 0:
        plugins_content_start = plugins_start + len(plugins_marker)
        plugins_end = block_end(plugins_content_start, 6)
        plugins_block = content[plugins_content_start:plugins_end]
        roots_start = plugins_block.find(roots_marker)
        if roots_start >= 0:
            roots_content_start = plugins_content_start + roots_start + len(roots_marker)
            insert_at = plugins_end
            sequence_indent = None
            cursor = roots_content_start
            for line in content[roots_content_start:plugins_end].splitlines(keepends=True):
                stripped = line.strip()
                indent = len(line) - len(line.lstrip(" "))
                if stripped.startswith("-") and sequence_indent is None:
                    sequence_indent = indent
                if stripped and indent == 6 and not stripped.startswith("-"):
                    insert_at = cursor
                    break
                cursor += len(line)
            return (
                content[:insert_at]
                + root_entry(sequence_indent if sequence_indent is not None else 8)
                + content[insert_at:]
            )

        insert_at = plugins_content_start
        roots_block = "      roots:\n" + root_entry(8)
        return content[:insert_at] + roots_block + content[insert_at:]

    block = (
        "    skills:\n"
        "      max_skill_md_bytes: 65536\n"
        "      max_available_summary_bytes: 8192\n"
        "    plugins:\n"
        "      sources:\n"
        "        - source_type: \"official\"\n"
        "          display_name: \"Apilots Skills\"\n"
        "          kind: \"git\"\n"
        "          url: \"https://github.com/apilots/skills\"\n"
        "          reference: \"main\"\n"
        "          sparse_paths:\n"
        "            - \"skills\"\n"
        "      roots:\n"
        f"{root_entry(8)}"
    )
    planner_start = content.find("    planner_mode:")
    if planner_start >= 0:
        return content[:planner_start] + block + content[planner_start:]
    raise SystemExit("unable to locate agent.kernel plugins block")

gateway_auth = os.environ.get("TALOS_TEST_GATEWAY_AUTH")
if gateway_auth is None:
    # Most Talos scenarios exercise local product flows. Cloud auth has a
    # dedicated scenario that opts back into real gateway auth explicitly.
    auth_value = "false"
else:
    auth_value = "true" if gateway_auth.lower() in ("1", "true", "yes", "on") else "false"
text = replace_section_path_value(text, ("gateway", "auth"), auth_value)

inner_model_provider = os.environ.get("TALOS_TEST_INNER_MODEL_PROVIDER")
inner_model_id = os.environ.get("TALOS_TEST_INNER_MODEL_ID")
if bool(inner_model_provider) != bool(inner_model_id):
    raise SystemExit(
        "TALOS_TEST_INNER_MODEL_PROVIDER and TALOS_TEST_INNER_MODEL_ID must be set together"
    )

for env_var, yaml_path, quote in (
    ("TALOS_TEST_PORT", ("gateway", "port"), False),
    ("TALOS_TEST_CONTEXT_COMPACTION_MAX_BYTES", ("agent", "kernel", "context_compaction_max_bytes"), False),
    ("TALOS_TEST_INNER_MODEL_PROVIDER", ("agent", "inner_model", "provider"), True),
    ("TALOS_TEST_INNER_MODEL_ID", ("agent", "inner_model", "id"), True),
    ("TALOS_TEST_CLOUD_API_BASE_URL", ("cloud", "api_base_url"), True),
    ("TALOS_TEST_CLOUD_WEB_BASE_URL", ("cloud", "web_base_url"), True),
):
    value = os.environ.get(env_var)
    if value:
        text = replace_section_path_value(text, yaml_path, json.dumps(value) if quote else value)

text = add_e2e_skill_root(text, talos_home)

if os.environ.get("TALOS_E2E_CASE_MODEL_MODE") == "mock":
    import urllib.parse
    import yaml

    mock_url = (os.environ.get("TALOS_E2E_MOCK_LLM_URL") or "").strip().rstrip("/")
    parsed = urllib.parse.urlparse(mock_url)
    if parsed.scheme != "http" or parsed.hostname not in ("127.0.0.1", "localhost") or not parsed.port:
        raise SystemExit("mock-migrated case requires local loopback TALOS_E2E_MOCK_LLM_URL")

    data = yaml.safe_load(text)
    llm = data.get("llm") if isinstance(data, dict) else None
    if not isinstance(llm, dict):
        raise SystemExit("mock-migrated case requires an llm configuration mapping")

    rewritten_providers = set()
    for provider_name, provider_cfg in llm.items():
        if provider_name == "custom_providers":
            if provider_cfg is None:
                continue
            if not isinstance(provider_cfg, dict):
                raise SystemExit("unsupported llm.custom_providers configuration in mock mode")
            for custom_name, custom_cfg in provider_cfg.items():
                if not isinstance(custom_cfg, dict):
                    raise SystemExit(f"unsupported custom provider entry in mock mode: {custom_name}")
                custom_cfg["base_url"] = f"{mock_url}/custom/{custom_name}"
                if custom_cfg.get("api_key") is not None:
                    custom_cfg["api_key"] = "talos-e2e-mock-key"
                rewritten_providers.add(custom_name)
        elif isinstance(provider_cfg, dict) and ("base_url" in provider_cfg or "models" in provider_cfg):
            provider_cfg["base_url"] = f"{mock_url}/{provider_name}"
            if provider_name != "ollama" or provider_cfg.get("api_key") is not None:
                provider_cfg["api_key"] = "talos-e2e-mock-key"
            rewritten_providers.add(provider_name)

    agent_cfg = data.get("agent") if isinstance(data.get("agent"), dict) else {}
    referenced_providers = [llm.get("provider")]
    inner_cfg = agent_cfg.get("inner_model")
    if isinstance(inner_cfg, dict):
        referenced_providers.append(inner_cfg.get("provider"))
    compaction_model = (agent_cfg.get("kernel") or {}).get("compaction", {}).get("model")
    if isinstance(compaction_model, dict):
        referenced_providers.append(compaction_model.get("provider"))
    for ref_provider in referenced_providers:
        if ref_provider and ref_provider not in rewritten_providers:
            raise SystemExit(f"unsupported model route provider in mock mode: {ref_provider}")

    text = yaml.safe_dump(data, sort_keys=False, allow_unicode=True)

config_path.write_text(text)
PY
}

require_command() {
  local cmd="$1"
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Missing required command: ${cmd}" >&2
    exit 1
  fi
}

resolve_cloud_server_binary() {
  local requested="${TALOS_CLOUD_SERVER_BIN:-cloud-server}"
  local resolved
  if [[ "${requested}" == */* ]]; then
    [[ -x "${requested}" ]] || {
      echo "Cloud auth fixture binary is not executable: ${requested}" >&2
      return 1
    }
    resolved="$(cd "$(dirname "${requested}")" && pwd)/$(basename "${requested}")"
  else
    resolved="$(command -v "${requested}" || true)"
    [[ -n "${resolved}" ]] || {
      echo "Cloud auth fixture binary '${requested}' was not found. Set TALOS_CLOUD_SERVER_BIN to its executable path." >&2
      return 1
    }
  fi
  printf '%s\n' "${resolved}"
}

has_real_llm_key() {
  [[ -n "${TALOS_LLM_ANTHROPIC_API_KEY:-}" \
    || -n "${TALOS_LLM_BAILIAN_API_KEY:-}" \
    || -n "${TALOS_LLM_DEEPSEEK_API_KEY:-}" \
    || -n "${TALOS_LLM_OPENAI_API_KEY:-}" \
    || -n "${TALOS_LLM_OPENROUTER_API_KEY:-}" ]]
}

wait_for_health() {
  local max_retry="${1:-60}"
  local retry=0
  while (( retry < max_retry )); do
    if [[ -n "${TALOS_SERVER_PID:-}" ]] && ! kill -0 "${TALOS_SERVER_PID}" >/dev/null 2>&1; then
      return 1
    fi
    if curl -sS "${HEALTH_URL}" >/dev/null 2>&1; then
      return 0
    fi
    retry=$((retry + 1))
    sleep 1
  done
  return 1
}

start_server() {
  cleanup_stale_server

  mkdir -p "${SCENARIO_REPORT_DIR}"
  prepare_talos_home
  : > "${SERVER_LOG}"
  TALOS_RESOURCE_DIR="${REPO_ROOT}" \
    "${TALOS_E2E_SERVER_BIN:-${TALOS_RS_DIR}/target/debug/talos-server}" >>"${SERVER_LOG}" 2>&1 &
  export TALOS_SERVER_PID=$!
  if ! wait_for_health 90; then
    echo "Server failed to start. See log: ${SERVER_LOG}" >&2
    stop_server
    exit 1
  fi
}

stop_server() {
  if [[ -n "${TALOS_SERVER_PID:-}" ]]; then
    terminate_pid "${TALOS_SERVER_PID}" TERM
    if ! wait_for_port_release 10; then
      terminate_pid "${TALOS_SERVER_PID}" KILL
      wait_for_port_release 5 || true
    fi
    wait "${TALOS_SERVER_PID}" 2>/dev/null || true
    unset TALOS_SERVER_PID
  fi
}

# Explicit paths are contracts: never silently replace an invalid supplied binary.
prepare_binary() {
  local variable="$1" filename="$2" package="$3" profile="${4:-debug}" configured resolved
  local command=(build --locked -p "${package}" --bin "${filename}")
  configured="${!variable:-}"
  if [[ -n "${configured}" ]]; then
    [[ -x "${configured}" ]] || { echo "Invalid ${variable}: executable required" >&2; return 1; }
    resolved="$(cd "$(dirname "${configured}")" && pwd)/$(basename "${configured}")"
  else
    if [[ "${profile}" == release ]]; then command+=(--release); fi
    (cd "${TALOS_RS_DIR}" && cargo "${command[@]}" >/dev/null)
    resolved="${TALOS_RS_DIR}/target/${profile}/${filename}"
  fi
  export "${variable}=${resolved}"
}
build_server_binary() { prepare_binary TALOS_E2E_SERVER_BIN talos-server talos-server; }
build_connections_binary() { prepare_binary TALOS_E2E_CONNECTIONS_BIN talos-connections talos-connections-bin; }
build_cli_binary() { prepare_binary TALOS_E2E_CLI_BIN talos talos-tui; }
build_sandbox_binary() {
  local runtime="${TALOS_E2E_SERVER_BIN:-${TALOS_E2E_CLI_BIN:-${TALOS_E2E_APP_SERVER_BIN:-${TALOS_E2E_CONNECTIONS_BIN:-}}}}" candidate
  if [[ -n "${TALOS_E2E_SANDBOX_BIN:-}" ]]; then
    prepare_binary TALOS_E2E_SANDBOX_BIN talos-linux-sandbox-launcher talos-linux-sandbox
    export TALOS_LINUX_SANDBOX_HELPER="${TALOS_E2E_SANDBOX_BIN}"
    return
  fi
  candidate="$(dirname "${runtime:-${TALOS_RS_DIR}/target/debug/talos-server}")/talos-linux-sandbox-launcher"
  if [[ -x "${candidate}" ]]; then
    export TALOS_E2E_SANDBOX_BIN="${candidate}" TALOS_LINUX_SANDBOX_HELPER="${candidate}"; return
  fi
  local profile=debug
  if [[ "$(basename "$(dirname "${candidate}")")" == release ]]; then profile=release; fi
  prepare_binary TALOS_E2E_SANDBOX_BIN talos-linux-sandbox-launcher talos-linux-sandbox "${profile}"
  export TALOS_LINUX_SANDBOX_HELPER="${TALOS_E2E_SANDBOX_BIN}"
}

e2e_resource() { python3 "${TALOS_E2E_DIR}/scripts/lifecycle.py" register "$@"; }
e2e_docker() { python3 "${TALOS_E2E_DIR}/scripts/lifecycle.py" docker "$@"; }
e2e_image() { python3 "${TALOS_E2E_DIR}/scripts/lifecycle.py" image "$@"; }

build_binaries() {
  if [[ "${TALOS_E2E_REQUIRED_BINARIES_READY:-}" == "1" ]]; then
    return 0
  fi


  build_server_binary
  build_cli_binary
}

build_app_server_binaries() {
  prepare_binary TALOS_E2E_APP_SERVER_BIN app-server app-server
  prepare_binary TALOS_E2E_APP_SERVER_TEST_CLIENT_BIN talos-app-server-test-client talos-app-server-test-client
}

_json_query() {
  local mode="$1"
  local json="$2"
  local key="${3:-}"
  printf '%s' "$json" | python3 -c '
import json
import sys

mode = sys.argv[1]
key = sys.argv[2] if len(sys.argv) > 2 else ""
raw = sys.stdin.read()
if mode == "raw" and not raw:
    print("")
    sys.exit(0)
try:
    node = json.loads(raw)
except Exception as exc:
    if mode == "raw":
        print("")
        sys.exit(0)
    print(f"invalid JSON response: {exc}", file=sys.stderr)
    sys.exit(1)

if mode != "raw":
    if not (isinstance(node, dict) and node.get("status") == "success" and "data" in node):
        print(f"expected ApiResponse success envelope, got: {raw}", file=sys.stderr)
        sys.exit(1)
    node = node["data"]
    if mode == "envelope":
        print(json.dumps(node, ensure_ascii=False, separators=(",", ":")))
        sys.exit(0)

for part in key.split("."):
    node = node.get(part) if isinstance(node, dict) else None
    if node is None:
        break
if node is None:
    print("")
elif isinstance(node, (dict, list)):
    print(json.dumps(node))
else:
    print(node)
' "$mode" "$key"
}

api_data_json() {
  _json_query envelope "$1"
}

json_get() {
  _json_query raw "$1" "$2"
}

api_json_get() {
  _json_query api "$1" "$2"
}

json_equal() {
  local left="$1"
  local right="$2"
  LEFT_JSON="${left}" RIGHT_JSON="${right}" python3 - <<'PY'
import json
import os

try:
    left = json.loads(os.environ.get("LEFT_JSON", ""))
    right = json.loads(os.environ.get("RIGHT_JSON", ""))
except Exception:
    raise SystemExit(1)
raise SystemExit(0 if left == right else 1)
PY
}

session_id_from_json() {
  local json="$1"
  json_get "${json}" "id"
}

session_start_defaults_path() {
  local session_id="$1"
  local safe_session_id
  safe_session_id="$(printf '%s' "${session_id}" | sed 's#[^A-Za-z0-9_.-]#-#g')"
  printf '%s/session-start-defaults/%s.json\n' "${SCENARIO_REPORT_DIR}" "${safe_session_id}"
}

new_session_id() {
  python3 - <<'PY'
import uuid

print(f"sess_{uuid.uuid4().hex}")
PY
}

remember_session_start_defaults() {
  local session_id="$1"
  local defaults="$2"
  local payload_path
  payload_path="$(session_start_defaults_path "${session_id}")"
  mkdir -p "$(dirname "${payload_path}")"
  printf '%s' "${defaults}" > "${payload_path}"
}

message_payload_with_session_defaults() {
  local session_id="$1"
  local payload="$2"
  local payload_path
  payload_path="$(session_start_defaults_path "${session_id}")"
  MESSAGE_PAYLOAD="${payload}" SESSION_ID="${session_id}" SESSION_PAYLOAD_PATH="${payload_path}" python3 - <<'PY'
import json
import os
from pathlib import Path

message_payload = json.loads(os.environ["MESSAGE_PAYLOAD"])
message_payload["sessionId"] = os.environ["SESSION_ID"]
payload_path = Path(os.environ["SESSION_PAYLOAD_PATH"])
if payload_path.is_file():
    session_payload = json.loads(payload_path.read_text())
    for key in ("providerKind", "modelSelection", "userPermissionMode", "projectId", "currentDirectory", "clientRequestId"):
        if key in session_payload and message_payload.get(key) is None:
            message_payload[key] = session_payload[key]
if message_payload.get("providerKind") is None:
    message_payload["providerKind"] = "kernel"

print(json.dumps(message_payload, ensure_ascii=False, separators=(",", ":")))
PY
}

usage_total_from_json() {
  local json="$1"
  local usage_total path
  for path in \
    "usage.tokens.total_tokens" \
    "usage.total_tokens" \
    "session.usage.tokens.total_tokens" \
    "session.usage.total_tokens" \
    "state.usage.tokens.total_tokens" \
    "state.usage.total_tokens"
  do
    usage_total="$(json_get "${json}" "${path}")"
    if [[ -n "${usage_total}" ]]; then
      echo "${usage_total}"
      return 0
    fi
  done
  return 0
}

send_message_ack() {
  local session_id="$1"
  local payload="$2"
  local idempotency_key="${3:-}"
  payload="$(message_payload_with_session_defaults "${session_id}" "${payload}")"
  local args=(
    -sS -X POST "${GATEWAY_URL}/v1/turns/start"
    -H "Content-Type: application/json"
  )
  if [[ -n "${idempotency_key}" ]]; then
    args+=(-H "Idempotency-Key: ${idempotency_key}")
  fi
  if [[ -n "${TALOS_E2E_BEARER_TOKEN:-}" ]]; then
    args+=(-H "Authorization: Bearer ${TALOS_E2E_BEARER_TOKEN}")
  fi
  curl "${args[@]}" -d "${payload}"
}

collect_timeline_events() {
  local session_id="$1"
  local turn_id="$2"
  local output_path="$3"
  local after_event_id="${4:-}"
  local stop_payload_types="${5:-turnCompleted,turnFailed}"

  SESSION_ID="${session_id}" \
  TURN_ID="${turn_id}" \
  OUTPUT_PATH="${output_path}" \
  AFTER_EVENT_ID="${after_event_id}" \
  STOP_PAYLOAD_TYPES="${stop_payload_types}" \
  GATEWAY_URL="${GATEWAY_URL}" \
  TALOS_E2E_BEARER_TOKEN="${TALOS_E2E_BEARER_TOKEN:-}" \
  python3 - <<'PY'
import json
import os
import sys
import time
import urllib.parse
import urllib.request

session_id = os.environ["SESSION_ID"]
turn_id = os.environ["TURN_ID"]
output_path = os.environ["OUTPUT_PATH"]
after_event_id = os.environ.get("AFTER_EVENT_ID", "")
stop_payload_types = {
    value for value in os.environ["STOP_PAYLOAD_TYPES"].split(",") if value
}
gateway_url = os.environ["GATEWAY_URL"].rstrip("/")

query = {"limit": "10000", "turn_id": turn_id}
if after_event_id:
    query["after_event_id"] = after_event_id
url = f"{gateway_url}/v1/sessions/{session_id}/events?{urllib.parse.urlencode(query)}"
request = urllib.request.Request(
    url,
    headers={
        "Accept": "text/event-stream",
        **(
            {"Authorization": f"Bearer {os.environ['TALOS_E2E_BEARER_TOKEN']}"}
            if os.environ.get("TALOS_E2E_BEARER_TOKEN")
            else {}
        ),
    },
)

deadline = time.monotonic() + 180
current = {"id": "", "event": "", "data": []}

def agent_event(record):
    event = record.get("event")
    return event.get("data", {}) if isinstance(event, dict) and event.get("type") == "agent" else {}

def reset():
    current["id"] = ""
    current["event"] = ""
    current["data"] = []

def flush(handle):
    if not current["data"]:
        reset()
        return False
    raw_data = "\n".join(current["data"])
    try:
        record = json.loads(raw_data)
    except Exception:
        reset()
        return False
    event_record = agent_event(record)
    if not event_record:
        reset()
        return False
    identity = event_record.get("identity") or {}
    if identity.get("turnId") != turn_id:
        raise RuntimeError(f"received event for unexpected turn: {identity.get('turnId')}")

    if current["id"]:
        handle.write(f"id: {current['id']}\n")
    if current["event"]:
        handle.write(f"event: {current['event']}\n")
    handle.write(f"data: {json.dumps(record, ensure_ascii=False, separators=(',', ':'))}\n\n")
    handle.flush()
    payload = event_record.get("payload") or {}
    done = payload.get("type") in stop_payload_types
    reset()
    return done

try:
    with urllib.request.urlopen(request, timeout=180) as response, open(output_path, "w", encoding="utf-8") as handle:
        for raw_line in response:
            if time.monotonic() >= deadline:
                raise TimeoutError(f"timed out collecting timeline events for turn {turn_id}")
            line = raw_line.decode("utf-8").rstrip("\r\n")
            if line == "":
                if flush(handle):
                    sys.exit(0)
                continue
            if line.startswith("id:"):
                current["id"] = line[3:].strip()
            elif line.startswith("event:"):
                current["event"] = line[6:].strip()
            elif line.startswith("data:"):
                current["data"].append(line[5:].strip())
except Exception as exc:
    print(f"collect_timeline_events failed: {exc}", file=sys.stderr)
    sys.exit(1)

print(f"turn stream ended before terminal event: {turn_id}", file=sys.stderr)
sys.exit(1)
PY
}

message_response_from_events() {
  local ack_json="$1"
  local events_path="$2"
ACK_JSON="${ack_json}" EVENTS_PATH="${events_path}" python3 - <<'PY'
import json
import os

ack = json.loads(os.environ["ACK_JSON"])
if not (isinstance(ack, dict) and ack.get("status") == "success" and isinstance(ack.get("data"), dict)):
    raise ValueError(f"turn start ack must be ApiResponse success envelope: {ack!r}")
ack = ack["data"]
events_path = os.environ["EVENTS_PATH"]

request_id = ack.get("requestId", "")
model = ""
output_text = ""
reasoning_text = ""
output = []
messages = {}
error_text = ""
usage = {
    "input_tokens": 0,
    "output_tokens": 0,
    "total_tokens": 0,
}
stop_reason = "end_turn"
metrics = None

def agent_event(record):
    event = record.get("event")
    return event.get("data", {}) if isinstance(event, dict) and event.get("type") == "agent" else {}

def upsert_block(message_id, block):
    if not message_id or not isinstance(block, dict):
        return
    message = messages.setdefault(message_id, {
        "messageId": message_id,
        "role": "agent",
        "blocks": [],
    })
    blocks = message.setdefault("blocks", [])
    block_id = block.get("blockId")
    for index, existing in enumerate(blocks):
        if existing.get("blockId") == block_id:
            blocks[index] = block
            return
    blocks.append(block)

def snake_stop_reason(value):
    return {
        "endTurn": "end_turn",
        "outputLimit": "output_limit",
        "transferUnresolved": "transfer_unresolved",
    }.get(value, value or "end_turn")

with open(events_path, "r", encoding="utf-8") as handle:
    for line in handle:
        if not line.startswith("data: "):
            continue
        event = agent_event(json.loads(line[6:]))
        payload = event.get("payload") or {}
        event_type = payload.get("type")
        data = payload.get("data") or {}
        if event_type == "messageStarted":
            message = data.get("message") or {}
            message_id = message.get("messageId")
            if message_id:
                messages[message_id] = message
        elif event_type == "messageBlockStarted":
            upsert_block(data.get("messageId"), data.get("block") or {})
        elif event_type == "messageBlockCompleted":
            upsert_block(data.get("messageId"), data.get("block") or {})
        elif event_type == "messageCompleted":
            message_id = data.get("messageId")
            if message_id:
                messages[message_id] = data
        elif event_type == "metricsUpdated":
            metrics = data
            usage = data.get("usage") or usage
        elif event_type == "waitingForInput":
            stop_reason = (
                "waiting_user_action"
                if data.get("type") == "userAction"
                else "waiting_for_input"
            )
        elif event_type == "turnCompleted":
            stop_reason = snake_stop_reason(data.get("stopReason"))
        elif event_type == "turnFailed":
            stop_reason = "error"
            error = data.get("error")
            if not isinstance(error, dict) or not isinstance(error.get("code"), str) or not isinstance(error.get("message"), str):
                raise ValueError(f"turnFailed payload must contain AgentErrorInfo: {payload!r}")
            error_text = "Error: " + str(error.get("message") or error.get("code") or "")

if error_text:
    output_text = error_text
else:
    for message in messages.values():
        for block in message.get("blocks") or []:
            content = block.get("content") or {}
            content_type = content.get("type")
            data = content.get("data") or {}
            if content_type == "assistantText" and data.get("phase") == "finalAnswer":
                output_text += data.get("text", "")
            elif content_type == "reasoning":
                reasoning_text += data.get("text", "")
if output_text:
    output.append({"type": "output_text", "text": output_text})

for message in messages.values():
    for block in message.get("blocks") or []:
        content = block.get("content") or {}
        content_type = content.get("type")
        data = content.get("data") or {}
        if content_type == "toolCall":
            arguments_state = data.get("arguments") or {}
            arguments = arguments_state.get("value", arguments_state.get("jsonFragment", {}))
            output.append({
                "type": "tool_call",
                "call_id": data.get("callId", ""),
                "name": data.get("name", ""),
                "arguments": arguments,
            })
        elif content_type == "toolResult":
            output.append({
                "type": "tool_result",
                "call_id": data.get("callId", ""),
                "tool_name": data.get("toolName", ""),
                "content": data.get("content") or [],
                "is_error": bool(data.get("isError", False)),
            })
        elif content_type == "executionSummary":
            output.append({"type": "execution_summary", "text": data.get("text", "")})

response = {
    "request_id": request_id,
    "message_id": ack.get("messageId", ""),
    "session_id": ack.get("sessionId", ""),
    "model": model,
    "output": output,
    "reasoning": [{"text": reasoning_text}] if reasoning_text else [],
    "stop_reason": stop_reason,
    "usage": usage,
    "metrics": metrics,
}
print(json.dumps(response, ensure_ascii=False, separators=(",", ":")))
PY
}

_send_message_events() {
  local session_id="$1"
  local payload="$2"
  local events_path="$3"
  local idempotency_key="${4:-}"
  local fail_on_missing_turn="${5:-0}"
  local ack_json
  local message_id
  local turn_id

  ack_json="$(send_message_ack "${session_id}" "${payload}" "${idempotency_key}")" || return $?
  message_id="$(api_json_get "${ack_json}" "messageId")"
  turn_id="$(api_json_get "${ack_json}" "turnId")"
  if [[ -z "${message_id}" || -z "${turn_id}" ]]; then
    if [[ "${fail_on_missing_turn}" == "1" ]]; then
      printf '%s\n' "${ack_json}" > "${events_path}"
      return 1
    fi
    printf '%s\n' "${ack_json}"
    return 2
  fi

  _LAST_MESSAGE_ACK_JSON="${ack_json}"
  collect_timeline_events "${session_id}" "${turn_id}" "${events_path}"
}

send_message_response() {
  local session_id="$1"
  local payload="$2"
  local log_name="$3"
  local idempotency_key="${4:-}"
  local events_log
  local rc=0

  events_log="$(scenario_report_path "${log_name}_events.log")"
  _LAST_MESSAGE_ACK_JSON=""
  _send_message_events "${session_id}" "${payload}" "${events_log}" "${idempotency_key}" 0 || rc=$?
  if [[ "${rc}" -eq 2 ]]; then
    return 0
  elif [[ "${rc}" -ne 0 ]]; then
    return "${rc}"
  fi
  message_response_from_events "${_LAST_MESSAGE_ACK_JSON}" "${events_log}"
}

send_message_sse_log() {
  local session_id="$1"
  local payload="$2"
  local output_path="$3"
  local idempotency_key="${4:-}"
  _send_message_events "${session_id}" "${payload}" "${output_path}" "${idempotency_key}" 1
}

log_case_json() {
  local case_name="$1"
  local request_payload="${2:-}"
  local response_payload="${3:-}"
  local request_file
  local response_file
  request_file="$(mktemp)"
  response_file="$(mktemp)"
  printf '%s' "${request_payload}" > "${request_file}"
  printf '%s' "${response_payload}" > "${response_file}"
  CASE_NAME="$case_name" REQUEST_JSON_FILE="${request_file}" RESPONSE_JSON_FILE="${response_file}" python3 - <<'PY'
import json
import os

case_name = os.environ.get("CASE_NAME", "")
request_file = os.environ.get("REQUEST_JSON_FILE", "")
response_file = os.environ.get("RESPONSE_JSON_FILE", "")

def load_text(path: str) -> str:
    if not path:
        return ""
    try:
        with open(path, "r", encoding="utf-8") as handle:
            return handle.read()
    except Exception:
        return ""

request_raw = load_text(request_file)
response_raw = load_text(response_file)

def parse_json(raw: str):
    if not raw:
        return None
    try:
        return json.loads(raw)
    except Exception:
        return {"raw": raw}

SECRET_KEY_PARTS = (
    "api_key",
    "apikey",
    "token",
    "secret",
    "password",
    "authorization",
)

def redact(value):
    if isinstance(value, dict):
        redacted = {}
        for key, child in value.items():
            normalized = str(key).lower().replace("-", "_")
            if any(part in normalized for part in SECRET_KEY_PARTS):
                redacted[key] = "<redacted>" if child is not None else None
            else:
                redacted[key] = redact(child)
        return redacted
    if isinstance(value, list):
        return [redact(item) for item in value]
    return value

record = {
    "case": case_name,
    "request": redact(parse_json(request_raw)),
    "response": redact(parse_json(response_raw)),
}
print("DETAIL_JSON " + json.dumps(record, ensure_ascii=False))
PY
  rm -f "${request_file}" "${response_file}"
}

if [[ -f "${TALOS_E2E_DIR}/scripts/e2e_scenario_helpers.sh" ]]; then
  # shellcheck disable=SC1091
  source "${TALOS_E2E_DIR}/scripts/e2e_scenario_helpers.sh"
fi

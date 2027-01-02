"""One private upstream and one real execution runtime per Gateway case."""

from contextlib import ExitStack
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

import yaml

from e2e_net import allocate_ephemeral_port, require, wait_for
from lifecycle import running_server
from model_protocol_fixture import chat_chunks
from mock_common import _match_tool_result, _role_texts, _tail_tool_results
from mock_config import apply_mock_config
from mock_tool_helpers import assert_bash_ok, assert_question_answer, require_tool, start_stream_request

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "talos-rs/crates/common/llm/mock/python"))
from mockllm import MockLlmServer


def upstream(transport, directory):
    steps = iter(["stream", "compact", "continue", "tool", "tool-result", "question",
                  "question-result", "cancel", "failure"])

    def handle(req):
        body = req["body"]
        users = "\n".join(_role_texts(body, "user"))
        if not body.get("stream") and "Mode: compaction" in users:
            require(next(steps, None) == "compact" and "confirmed stream" in users,
                    "compaction missed completed reply")
            return {"text": json.dumps({"mode": "compaction", "title": "Gateway",
                                        "facts": ["summary-gateway-42"], "memory_candidates": []})}
        _, body, _, auxiliary = start_stream_request(transport, req)
        if auxiliary is not None:
            return auxiliary
        prompt, results = _tail_tool_results(body)
        step = next(steps, None)
        require(step is not None and (step.endswith("-result") or step in prompt),
                f"unexpected model call at {step}")
        if step == "continue":
            require("summary-gateway-42" in json.dumps(body), "missing compacted context")
        if step in ("tool", "question"):
            name = "Bash" if step == "tool" else "AskUserQuestion"
            require_tool(transport, body, name)
            if step == "tool":
                marker = shlex.quote(str(directory / "bash-executions"))
                chunks = chat_chunks("call_tool", "off", False,
                                     command=f"printf x >> {marker} && printf gateway-tool-ok")
                chunks[0]["choices"][0]["delta"]["content"] = "starting tool "
                return {"sse": chunks}
            args = {
                "header": "Next", "question": "Which action?",
                "options": [{"id": key, "label": key.title(), "description": key} for key in ("plan", "run")],
            }
            return {"tool": {"id": f"call_{step}", "name": name, "arguments": args}}
        if step.endswith("-result"):
            step = step.removesuffix("-result")
            output = _match_tool_result(transport, results, f"call_{step}")
            if step == "tool":
                require(assert_bash_ok(transport, output) == "gateway-tool-ok", "wrong Bash output")
                # Keep the Turn running through replay, then deliver the final live delta.
                (directory / "tool-result-ready").touch()
                wait_for((directory / "tool-resubscribed").exists, "Timeline resubscription")
            else:
                assert_question_answer(transport, output, answer_type="selectedOption", expected_value="plan")
        if step == "cancel":
            return {"text": "partial", "wait_for_disconnect": True}
        if step == "failure":
            return {"status": 401, "json": {"error": {"type": "authentication_error", "message": "synthetic"}}}
        return {"text": f"confirmed {step}"}

    return handle, steps


def run(transport):
    with ExitStack() as stack:
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(dir=os.environ["TALOS_E2E_TMP_ROOT"])))
        handle, steps = upstream(transport, directory)
        model = stack.enter_context(MockLlmServer(handle))
        os.environ.update(TALOS_E2E_CASE_MODEL_MODE="mock", TALOS_E2E_MOCK_LLM_URL=model.url,
                          TALOS_RESOURCE_DIR=str(ROOT), GATEWAY_EVIDENCE=str(directory), GATEWAY_TRANSPORT=transport)
        if transport == "relay":
            from multi_computer.fixture import Cluster

            cluster = Cluster(node_names=("execution",), contract_auth=True)
            stack.callback(cluster.close)
            cluster.start()
            # The SDK owns a separate login and signing key from the Python fixture.
            # Both phases use this same identity and private key.
            token = cluster.web_session("alice")
            key_path = directory / "gateway-device.pkcs8"
            with os.fdopen(os.open(key_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as key:
                subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-outform", "DER"],
                               stdout=key, stderr=subprocess.PIPE, check=True)
            os.environ.update(GATEWAY_ENDPOINT=cluster.connections_url,
                              GATEWAY_NODE=cluster.resolve_node_id("execution"),
                              GATEWAY_TOKEN=token, GATEWAY_ACCOUNT_ID=cluster.users["alice"]["user"]["user_id"],
                              GATEWAY_CA_FILE=str(cluster.cert), GATEWAY_DEVICE_KEY_FILE=str(key_path))
        else:
            home = directory / "home"
            config = home / "conf/talos.yaml"
            config.parent.mkdir(parents=True)
            document = yaml.safe_load((ROOT / "conf/talos-dev.yaml").read_text())
            apply_mock_config(document)
            port = allocate_ephemeral_port()
            document["gateway"].update(host="127.0.0.1", port=port, auth=False)
            config.write_text(yaml.safe_dump(document, sort_keys=False))
            os.environ.update(TALOS_HOME=str(home), TALOS_CONFIG=str(config))
            if transport == "http":
                endpoint = f"http://127.0.0.1:{port}"
                report = Path(os.environ["TALOS_SCENARIO_REPORT_DIR"])
                stack.enter_context(running_server(endpoint, report / "server.log", os.environ, grace=10))
                os.environ.update(GATEWAY_ENDPOINT=endpoint, GATEWAY_NODE="local", GATEWAY_TOKEN="fixture")
            if transport == "stdio":
                os.environ["TALOS_APP_SERVER_BIN"] = os.environ["TALOS_E2E_APP_SERVER_BIN"]
        for phase in ("exercise", "reconnect"):
            result = subprocess.run(
                [os.environ["TALOS_E2E_APP_SERVER_TEST_CLIENT_BIN"], "gateway-contract"],
                cwd=directory, env=dict(os.environ, GATEWAY_PHASE=phase), check=False, timeout=120,
            )
            require(not model.errors, f"mockllm assertions: {model.errors}")
            result.check_returncode()
        require((directory / "bash-executions").read_bytes() == b"x", "expected exactly one Bash execution")
        require(next(steps, None) is None, "missing upstream step")
    print(f"CASE gateway_contract_{transport} PASS")


if __name__ == "__main__":
    run(sys.argv[1])

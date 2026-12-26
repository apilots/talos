"""End-to-end multi-computer scenarios over talos-connections + Talos A/B talos-server."""

from pathlib import Path
import signal
import sys
import time
import uuid

from fixture import Cluster, data, http_status, require, wait_for


def passed(case):
    print(f"CASE {case} PASS", flush=True)


def final_answer(events):
    return Cluster.extract_final_text(events)


def _assert_connections_has_no_business_tables(cluster):
    rows = cluster.connections_query(
        "SELECT name FROM sqlite_master WHERE type='table' ORDER BY name"
    )
    tables = {row[0] for row in rows}
    require("agent_nodes" in tables, f"connections.db missing agent_nodes: {tables}")
    for forbidden in ("sessions", "agents", "execution_events", "timeline"):
        require(forbidden not in tables, f"connections.db unexpectedly contains business table {forbidden}")


def _assert_error(status, body, expected_statuses, expected_codes=()):
    require(
        status in expected_statuses,
        f"Expected HTTP status in {expected_statuses}, got {status}: {body}",
    )
    require(
        isinstance(body, dict) and body.get("status") == "error",
        f"Expected error envelope, got: {body}",
    )
    if expected_codes:
        code = body.get("error", {}).get("code")
        require(code in expected_codes, f"Expected error code in {expected_codes}, got {code}: {body}")


def registration(cluster):
    cluster.start(require_model=False)
    talos_a = cluster.nodes["talos-a"]
    talos_b = cluster.nodes["talos-b"]

    health = cluster.node_http(None, None, "/health")[1]
    require(
        health.get("cloud_auth_url") == cluster.cloud_url,
        f"talos-connections /health mismatch: {health}",
    )

    listed = data(cluster.node_http("alice", None, "/v1/computers?limit=100")[1])
    by_id = {item["nodeId"]: item for item in listed["data"]}
    require(talos_a["node_id"] in by_id and talos_b["node_id"] in by_id, f"Missing nodes: {by_id}")
    alice_id = cluster.users["alice"]["user"]["user_id"]
    for label, node in (("talos-a", talos_a), ("talos-b", talos_b)):
        info = by_id[node["node_id"]]
        require(info["available"] is True, f"{label} was not available: {info}")
        require(info["status"] == "enabled", f"{label} status mismatch: {info}")
        require(info["ownerUserId"] == alice_id, f"{label} ownerUserId mismatch: {info}")
        require(info.get("leaseExpiresAt") is not None, f"{label} missing leaseExpiresAt: {info}")
        require(info.get("systemInfo") is not None, f"{label} missing systemInfo: {info}")

    # Invalid node registration credential must be rejected cleanly.
    bad_status, bad_body = http_status(
        f"{cluster.url}/v1/connections/register",
        {"auth": {"nodeId": talos_b["node_id"], "token": "invalid-token"}, "systemInfo": None},
    )
    _assert_error(bad_status, bad_body, (401,), ("unauthenticated",))

    # Rename talos-b and verify directory reflects update.
    new_name = f"talos-b-{uuid.uuid4().hex[:8]}"
    renamed_status, renamed_body = cluster.node_http(
        "alice",
        None,
        f"/v1/computers/{talos_b['node_id']}/name",
        {"nodeId": talos_b["node_id"], "displayName": new_name},
        method="PATCH",
    )
    require(renamed_status == 200, f"Rename failed ({renamed_status}): {renamed_body}")
    require(cluster.info("talos-b")["displayName"] == new_name, "Rename did not persist")

    # Disable then re-enable talos-b via /v1/computers/:nodeId/status.
    dis_status, dis_body = cluster.node_http(
        "alice",
        None,
        f"/v1/computers/{talos_b['node_id']}/status",
        {"nodeId": talos_b["node_id"], "status": "disabled"},
        method="PUT",
    )
    require(dis_status == 200 and data(dis_body)["status"] == "disabled", f"Disable failed: {dis_body}")
    blocked_status, blocked_body = cluster.node_http("alice", "talos-b", "/v1/workspace/info")
    _assert_error(blocked_status, blocked_body, (403, 503), ("permissionDenied", "serviceUnavailable"))

    en_status, en_body = cluster.node_http(
        "alice",
        None,
        f"/v1/computers/{talos_b['node_id']}/status",
        {"nodeId": talos_b["node_id"], "status": "enabled"},
        method="PUT",
    )
    require(en_status == 200 and data(en_body)["status"] == "enabled", f"Enable failed: {en_body}")

    # Stop talos-b -> unavailable; restart -> reconnects over WSS Relay.
    cluster.stop(talos_b["process"])
    wait_for(lambda: cluster.info("talos-b")["available"] is False, "talos-b marked unavailable after stop")
    cluster.start_node("talos-b")
    ws_status, ws_body = cluster.node_http("alice", "talos-b", "/v1/workspace/info")
    require(ws_status == 200 and data(ws_body).get("userWorkspaceDir"), f"talos-b failed after reconnect: {ws_body}")

    _assert_connections_has_no_business_tables(cluster)


def routing(cluster):
    cluster.start(require_model=True)
    talos_a = cluster.nodes["talos-a"]
    talos_b = cluster.nodes["talos-b"]

    marker_a = f"ROUTE_A_{uuid.uuid4().hex[:8]}"
    marker_b = f"ROUTE_B_{uuid.uuid4().hex[:8]}"
    sess_a, text_a, _ = cluster.turn(
        "alice",
        f"Reply with exact token {marker_a} and nothing else.",
        node_id=talos_a["node_id"],
    )
    require(marker_a in text_a, f"talos-a response missing marker: {text_a!r}")

    sess_b, text_b, _ = cluster.turn(
        "alice",
        f"Reply with exact token {marker_b} and nothing else.",
        node_id=talos_b["node_id"],
    )
    require(marker_b in text_b, f"talos-b response missing marker: {text_b!r}")

    # Cross-server product routing: send to talos-a HTTP gateway with x-talos-computer = talos-b (and vice versa).
    ws_b_via_a_status, ws_b_via_a = cluster.node_http(
        "alice",
        talos_b["node_id"],
        "/v1/workspace/info",
        via=talos_a["url"],
    )
    require(ws_b_via_a_status == 200, f"talos-a -> talos-b relay failed: {ws_b_via_a}")
    require(
        str(talos_b["home"]) in data(ws_b_via_a)["userWorkspaceDir"],
        f"Cross-node workspace info did not come from talos-b: {ws_b_via_a}",
    )

    hist_b_status, hist_b = cluster.node_http(
        "alice",
        talos_b["node_id"],
        f"/v1/sessions/{sess_b}/history",
        via=talos_a["url"],
    )
    require(hist_b_status == 200, f"History via talos-a -> talos-b failed: {hist_b}")
    require(marker_b in str(hist_b), f"talos-b history missing {marker_b}: {hist_b}")

    ws_a_via_b_status, ws_a_via_b = cluster.node_http(
        "alice",
        talos_a["node_id"],
        "/v1/workspace/info",
        via=talos_b["url"],
    )
    require(ws_a_via_b_status == 200, f"talos-b -> talos-a relay failed: {ws_a_via_b}")
    require(
        str(talos_a["home"]) in data(ws_a_via_b)["userWorkspaceDir"],
        f"Cross-node workspace info did not come from talos-a: {ws_a_via_b}",
    )

    # Strict session-store isolation between nodes and talos-connections.
    require(
        cluster.node_query("talos-a", "SELECT session_key FROM sessions WHERE session_key=?", (sess_a,)),
        "talos-a missing its own session",
    )
    require(
        not cluster.node_query("talos-a", "SELECT session_key FROM sessions WHERE session_key=?", (sess_b,)),
        "talos-b session leaked to talos-a",
    )
    require(
        cluster.node_query("talos-b", "SELECT session_key FROM sessions WHERE session_key=?", (sess_b,)),
        "talos-b missing its own session",
    )
    require(
        not cluster.node_query("talos-b", "SELECT session_key FROM sessions WHERE session_key=?", (sess_a,)),
        "talos-a session leaked to talos-b",
    )
    _assert_connections_has_no_business_tables(cluster)


def reliability(cluster):
    cluster.start(require_model=True)
    talos_a = cluster.nodes["talos-a"]
    talos_b = cluster.nodes["talos-b"]

    sess_b, text_b, _ = cluster.turn(
        "alice",
        "Reply RELIABLE_OK.",
        node_id=talos_b["node_id"],
    )
    require("RELIABLE_OK" in text_b, f"Unexpected talos-b reply: {text_b!r}")
    cluster.wait_node_settlement("talos-b", sess_b)

    # Pause talos-b (SIGSTOP): requests to talos-b fail cleanly while talos-a remains healthy.
    talos_b["process"].send_signal(signal.SIGSTOP)
    try:
        paused_status, paused_body = cluster.node_http(
            "alice",
            talos_b["node_id"],
            "/v1/workspace/info",
            timeout=60,
        )
        _assert_error(
            paused_status,
            paused_body,
            (503, 504),
            ("serviceUnavailable", "timeout", "providerUnavailable"),
        )
        _, text_a, _ = cluster.turn("alice", "Reply HEALTHY_A.", node_id=talos_a["node_id"])
        require("HEALTHY_A" in text_a, f"talos-a degraded while talos-b paused: {text_a!r}")
    finally:
        talos_b["process"].send_signal(signal.SIGCONT)

    # Wait for talos-b to automatically reconnect its WSS Relay after SIGCONT and accept new turns.
    wait_for(
        lambda: cluster.info("talos-b")["available"]
        and cluster.node_http("alice", talos_b["node_id"], "/v1/workspace/info")[0] == 200,
        "talos-b recovery after SIGCONT",
    )
    _, resumed_text, _ = cluster.turn("alice", "Reply RESUMED_B.", node_id=talos_b["node_id"])
    require("RESUMED_B" in resumed_text, f"talos-b failed after resume: {resumed_text!r}")

    # Verify turn interruption through talos-connections WSS Relay.
    slow_sess, start_body = cluster.start_turn(
        "alice",
        "Use Bash to run: sleep 30 && echo NEVER_REACHED. Then summarize.",
        node_id=talos_a["node_id"],
    )
    turn_id = data(start_body)["turnId"]
    int_status, int_body = cluster.node_http(
        "alice",
        talos_a["node_id"],
        "/v1/turns/interrupt",
        {"identity": {"sessionId": slow_sess, "turnId": turn_id}},
    )
    require(int_status == 200, f"Turn interrupt failed ({int_status}): {int_body}")
    cluster.wait_node_settlement("talos-a", slow_sess)


def collaboration(cluster):
    """Verify cross-node standard Session <-> Personal Agent collaboration via talos-connections."""
    cluster.start(require_model=True)
    talos_a = cluster.nodes["talos-a"]
    talos_b = cluster.nodes["talos-b"]

    # 1. Standard Session on Talos A produces a unique handoff token.
    marker_a = f"HANDOFF_A2B_{uuid.uuid4().hex[:8]}"
    sess_a, text_a, _ = cluster.turn(
        "alice",
        f"Reply with exact handoff code {marker_a} and nothing else.",
        node_id=talos_a["node_id"],
    )
    require(marker_a in text_a, f"Talos A standard session missing marker: {text_a!r}")

    # Verify history on Talos A via talos-connections contains the handoff marker.
    hist_a_status, hist_a = cluster.node_http(
        "alice",
        talos_a["node_id"],
        f"/v1/sessions/{sess_a}/history",
    )
    require(hist_a_status == 200 and marker_a in str(hist_a), f"Talos A history missing marker: {hist_a}")

    # 2. Create Personal Agent on Talos B via talos-connections Relay.
    agent_b = cluster.create_agent(
        "alice",
        talos_b["node_id"],
        "reviewer-b",
        "Reviewer B",
        description="Remote reviewer Personal Agent on Talos B",
    )
    agent_b_conv_id = agent_b["summary"]["conversationSessionId"]
    require(agent_b_conv_id, f"Talos B Personal Agent missing conversationSessionId: {agent_b}")

    # Verify Talos A can also discover Talos B's Personal Agent via talos-connections Relay.
    agents_b_status, agents_b_body = cluster.node_http(
        "alice",
        talos_b["node_id"],
        "/v1/agents",
        via=talos_a["url"],
    )
    require(agents_b_status == 200, f"List Talos B agents via Talos A failed: {agents_b_body}")
    listed_b_ids = {item["agentRef"]["agentId"] for item in data(agents_b_body)["data"]}
    require("reviewer-b" in listed_b_ids, f"reviewer-b not visible in relayed /v1/agents: {agents_b_body}")

    # 3. Standard Session on Talos A -> Personal Agent on Talos B via talos-connections Relay.
    # Start turn on the Personal Agent's conversationSessionId via /v1/turns/start.
    _, reply_b, events_b = cluster.turn(
        "alice",
        f"Received from Talos A session {sess_a}: {text_a.strip()}. Confirm by echoing exact token {marker_a}.",
        session=agent_b_conv_id,
        node_id=talos_b["node_id"],
        agent_id="reviewer-b",
    )
    require(marker_a in reply_b, f"Talos B Personal Agent did not process Talos A handoff: {reply_b!r}")
    require(events_b[-1]["payload"]["type"] == "turnCompleted", "Talos B Personal Agent turn did not complete")
    require(
        cluster.node_query("talos-b", "SELECT session_key FROM sessions WHERE session_key=?", (agent_b_conv_id,)),
        "Talos B did not persist Personal Agent conversation session",
    )

    # 4. Reverse direction: Personal Agent on Talos A + Standard Session on Talos B -> Talos A Personal Agent.
    agent_a = cluster.create_agent(
        "alice",
        talos_a["node_id"],
        "planner-a",
        "Planner A",
        description="Remote planner Personal Agent on Talos A",
    )
    agent_a_conv_id = agent_a["summary"]["conversationSessionId"]
    require(agent_a_conv_id, f"Talos A Personal Agent missing conversationSessionId: {agent_a}")

    marker_b = f"HANDOFF_B2A_{uuid.uuid4().hex[:8]}"
    sess_b, text_b, _ = cluster.turn(
        "alice",
        f"Reply with exact handoff code {marker_b} and nothing else.",
        node_id=talos_b["node_id"],
    )
    require(marker_b in text_b, f"Talos B standard session missing marker: {text_b!r}")

    # Route turn from Talos B's gateway through talos-connections Relay to Talos A's Personal Agent.
    _, reply_a, events_a = cluster.turn(
        "alice",
        f"Received from Talos B session {sess_b}: {text_b.strip()}. Confirm by echoing exact token {marker_b}.",
        session=agent_a_conv_id,
        node_id=talos_a["node_id"],
        via=talos_b["url"],
        agent_id="planner-a",
    )
    require(marker_b in reply_a, f"Talos A Personal Agent did not process Talos B handoff: {reply_a!r}")
    require(events_a[-1]["payload"]["type"] == "turnCompleted", "Talos A Personal Agent turn did not complete")
    require(
        cluster.node_query("talos-a", "SELECT session_key FROM sessions WHERE session_key=?", (agent_a_conv_id,)),
        "Talos A did not persist Personal Agent conversation session",
    )

    # 5. Strict owner isolation: Bob cannot read or send to Alice's Personal Agents or Sessions.
    for path, body in (
        (f"/v1/agents/reviewer-b?nodeId={talos_b['node_id']}", None),
        (f"/v1/sessions/{agent_b_conv_id}/send", {"clientRequestId": "bob-denied", "sessionId": agent_b_conv_id, "input": {"type": "text", "text": "hijack"}}),
        (f"/v1/sessions/{sess_a}/history", None),
    ):
        bob_status, bob_body = cluster.node_http("bob", talos_b["node_id"], path, body)
        _assert_error(bob_status, bob_body, (403, 404), ("permissionDenied", "resourceNotFound"))

    _assert_connections_has_no_business_tables(cluster)


def workspace(cluster):
    cluster.start(require_model=True)
    talos_a = cluster.nodes["talos-a"]
    talos_b = cluster.nodes["talos-b"]

    ws_a = data(cluster.node_http("alice", talos_a["node_id"], "/v1/workspace/info")[1])["userWorkspaceDir"]
    ws_b = data(cluster.node_http("alice", talos_b["node_id"], "/v1/workspace/info")[1])["userWorkspaceDir"]
    require(ws_a != ws_b, f"Distinct nodes shared workspace dir: {ws_a}")
    require(str(talos_a["home"]) in ws_a and str(talos_b["home"]) in ws_b, f"Unexpected workspace paths: {ws_a}, {ws_b}")

    file_a = f"talos_a_iso_{uuid.uuid4().hex[:8]}.txt"
    marker_a = f"MARKER_A_{uuid.uuid4().hex}"
    _, reply_a, _ = cluster.turn(
        "alice",
        f"Use Bash once to run: printf '%s' '{marker_a}' > '{file_a}'. Then reply WROTE_A.",
        node_id=talos_a["node_id"],
    )
    require("WROTE_A" in reply_a, f"Unexpected talos-a tool reply: {reply_a!r}")
    cluster.verify_file("talos-a", file_a, marker_a)

    file_b = f"talos_b_iso_{uuid.uuid4().hex[:8]}.txt"
    marker_b = f"MARKER_B_{uuid.uuid4().hex}"
    _, reply_b, _ = cluster.turn(
        "alice",
        f"Use Bash once to run: printf '%s' '{marker_b}' > '{file_b}'. Then reply WROTE_B.",
        node_id=talos_b["node_id"],
    )
    require("WROTE_B" in reply_b, f"Unexpected talos-b tool reply: {reply_b!r}")
    cluster.verify_file("talos-b", file_b, marker_b)


def parity(cluster):
    cluster.start(require_model=True)
    for label in ("talos-a", "talos-b"):
        node = cluster.nodes[label]
        m1 = f"PARITY_1_{label}_{uuid.uuid4().hex[:6]}"
        m2 = f"PARITY_2_{label}_{uuid.uuid4().hex[:6]}"
        session_id, text1, _ = cluster.turn(
            "alice",
            f"Reply with exact token {m1}.",
            node_id=node["node_id"],
        )
        require(m1 in text1, f"{label} initial turn missing {m1}: {text1!r}")

        _, text2, _ = cluster.send_session(
            "alice",
            node["node_id"],
            session_id,
            f"Reply with exact token {m2}.",
        )
        require(m2 in text2, f"{label} session/send missing {m2}: {text2!r}")

        hist_status, hist_body = cluster.node_http("alice", node["node_id"], f"/v1/sessions/{session_id}/history")
        require(hist_status == 200 and m1 in str(hist_body) and m2 in str(hist_body), f"{label} history mismatch: {hist_body}")

        compact_status, compact_body = cluster.node_http(
            "alice",
            node["node_id"],
            f"/v1/sessions/{session_id}/compact",
            method="POST",
        )
        require(compact_status == 200 and compact_body.get("status") == "success", f"{label} compact failed: {compact_body}")

        close_status, close_body = cluster.node_http(
            "alice",
            node["node_id"],
            f"/v1/sessions/{session_id}/close",
            method="POST",
        )
        require(close_status == 200 and close_body.get("status") == "success", f"{label} close failed: {close_body}")

        rows = cluster.node_query("talos-a" if label == "talos-a" else "talos-b",
                                  "SELECT session_key FROM sessions WHERE session_key=?",
                                  (session_id,))
        require(len(rows) == 1, f"{label} unified sessions row missing for {session_id}")
        event_record = cluster.last_node_event(label, session_id)
        require(isinstance(event_record, dict), f"{label} history jsonl event unreadable")


def lease_expiry(cluster):
    cluster.start(require_model=False)
    cred_exp = int(time.time()) + 4
    node_c = cluster.start_node("talos-c", owner="alice", credential_expires_at=cred_exp)
    node_c_id = node_c["node_id"]

    info = cluster.info("talos-c")
    require(info["available"] is True, f"talos-c should initially be available: {info}")
    require(
        info["leaseExpiresAt"] is not None and info["leaseExpiresAt"] <= cred_exp,
        f"talos-c lease should be bounded by short credentialExpiresAt={cred_exp}: {info}",
    )

    wait_for(
        lambda: cluster.info("talos-c")["available"] is False,
        "talos-c lease expiry transition to unavailable",
        seconds=15,
    )
    expired_status, expired_body = cluster.node_http("alice", node_c_id, "/v1/workspace/info")
    _assert_error(expired_status, expired_body, (410, 503), ("resourceExpired", "serviceUnavailable"))

    # Rotate credential and restart talos-c -> restores WSS Relay availability.
    rot_status, rot_body = cluster.node_http(
        "alice",
        None,
        f"/v1/computers/{node_c_id}/credential",
        {"nodeId": node_c_id, "expiresAt": int(time.time()) + 600},
    )
    require(rot_status == 200, f"Credential rotation failed: {rot_body}")
    new_token = data(rot_body)["token"]
    cluster.stop(node_c["process"])
    cluster.start_node("talos-c", owner="alice", node_id=node_c_id, credential_token=new_token)

    ok_status, ok_body = cluster.node_http("alice", node_c_id, "/v1/workspace/info")
    require(ok_status == 200 and data(ok_body).get("userWorkspaceDir"), f"talos-c unavailable after rotation: {ok_body}")


def rpc_boundaries(cluster):
    cluster.start(require_model=False)
    talos_a_id = cluster.nodes["talos-a"]["node_id"]

    # 1. Unauthenticated access rejected with 401.
    for path, comp in (("/v1/computers", None), ("/v1/workspace/info", talos_a_id)):
        status, body = cluster.node_http(None, comp, path)
        _assert_error(status, body, (401,), ("unauthenticated",))

    # 2. Product route on talos-connections without x-talos-computer fails cleanly.
    no_hdr_status, no_hdr_body = cluster.node_http("alice", None, "/v1/workspace/info")
    _assert_error(no_hdr_status, no_hdr_body, (400,), ("invalidRequest",))

    # 3. Non-owner Bob cannot view, route to, rotate credential of, or delete Alice's computer.
    for method, path, payload, comp in (
        ("GET", f"/v1/computers/{talos_a_id}", None, None),
        ("GET", "/v1/workspace/info", None, talos_a_id),
        ("POST", f"/v1/computers/{talos_a_id}/credential", {"nodeId": talos_a_id, "expiresAt": int(time.time()) + 60}, None),
        ("DELETE", f"/v1/computers/{talos_a_id}", None, None),
    ):
        status, body = cluster.node_http("bob", comp, path, payload, method=method)
        _assert_error(status, body, (403, 404), ("permissionDenied", "resourceNotFound"))

    # 4. Unknown computer UUID rejected.
    ghost_id = "22222222-2222-4222-8222-222222222222"
    ghost_status, ghost_body = cluster.node_http("alice", ghost_id, "/v1/workspace/info")
    _assert_error(ghost_status, ghost_body, (404,), ("resourceNotFound",))

    # 5. Invalid payload rejected with structured error envelope (never 500).
    bad_turn_status, bad_turn_body = cluster.node_http(
        "alice",
        talos_a_id,
        "/v1/turns/start",
        {"unexpected": True},
    )
    _assert_error(bad_turn_status, bad_turn_body, (400, 422), ("invalidRequest",))


SCENARIOS = {
    "registration": registration,
    "routing": routing,
    "reliability": reliability,
    "collaboration": collaboration,
    "workspace": workspace,
    "parity": parity,
    "lease_expiry": lease_expiry,
    "rpc_boundaries": rpc_boundaries,
}


CONTRACT_AUTH_SCENARIOS = frozenset({"registration", "lease_expiry", "rpc_boundaries"})


def main():
    args = sys.argv[1:]
    if len(args) not in (1, 2) or args[0] not in SCENARIOS or (len(args) == 2 and args[1] != "--contract-auth"):
        raise SystemExit(f"Usage: {sys.argv[0]} <{'|'.join(SCENARIOS)}> [--contract-auth]")
    scenario = args[0]
    contract_auth = len(args) == 2
    if contract_auth and scenario not in CONTRACT_AUTH_SCENARIOS:
        raise SystemExit(f"--contract-auth is only supported for: {', '.join(sorted(CONTRACT_AUTH_SCENARIOS))}")
    if contract_auth:
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "computer_workspace"))
        from deletion_auth_fixture import ContractAuthCluster

        cluster = ContractAuthCluster()
        print("DETAIL auth=explicit-contract-fixture", flush=True)
    else:
        cluster = Cluster()
        print("DETAIL auth=real-isolated-cloud", flush=True)
    outcome = "FAIL"
    try:
        SCENARIOS[scenario](cluster)
        outcome = "PASS"
    finally:
        cluster.close()
        print(f"CASE multi_computer_{scenario} {outcome}", flush=True)


if __name__ == "__main__":
    main()

"""Exercise exact user approvals on delegated Work through the real kernel."""
import asyncio
import json
import time
from pathlib import Path

from agent_team import create, finished, outcome, refused, work
from app_server_client import TIMEOUT
from e2e_net import require
from mock_tool_helpers import assert_bash_ok, assert_tool_error


async def approval(rpc, steps):
    lead = await create(rpc, "lead")
    await create(rpc, "maker")
    session = lead["conversationSessionId"]

    async def delegations():
        return (await rpc("session/activity", {"sessionId": session, "action": {"type": "delegations"}}))["items"]

    for decision in ("allowOnce", "deny", "cancel"):
        start = f"approval-start-{decision}"
        private = f"approval-private-{decision}"
        result = f"approval-result-{decision}"
        filename = f"approval-{decision}-marker"
        command = f"printf %s {decision} >> {filename}"
        public = (f"approval-public-{decision}: command executed once" if decision == "allowOnce"
                  else f"approval-public-{decision}: approval denied; command was not executed")

        def complete(text, decision=decision, result=result):
            if decision == "allowOnce":
                assert_bash_ok("Work approval", text)
            else:
                assert_tool_error("Work approval", text, error_kind="permission_rejection", message_contains="denied")
            return (result + ": command executed" if decision == "allowOnce"
                    else result + ": approval denied; command was not executed")

        # Keep direct allow and cancellation. Exercise denial across a peer boundary.
        peer = decision == "deny"
        if peer:
            steps.append((start, {"action": "message", "text": "Asking for a check.", "requests": [
                {"agentId": "maker", "text": "peer-approval", "purpose": "request"}]}))
        steps.extend([
            ("peer-approval" if peer else start, {"action": "assign", "text": "Starting the check.", "tasks": [{"title": "Approval check", "objective": private}]}),
            (private, {"tool": {"id": f"call-work-{decision}", "name": "Bash", "arguments": {"command": command}},
                       "complete": complete if decision != "cancel" else None}),
        ])
        if peer:
            steps.append((result, {"action": "reply", "text": "peer-blocked"}))
        if decision != "cancel":
            steps.append(("peer-blocked" if peer else result, {"action": "reply", "text": public}))
        turn = await rpc("agent/send", {"agentRef": lead["agentRef"], "text": start, "clientRequestId": start})
        deadline = time.monotonic() + TIMEOUT
        while True:
            branches = await delegations()
            waiting = [sid for branch in branches for sid in branch.get("waitingSessionIds", [])]
            if waiting:
                break
            require(time.monotonic() < deadline, "Delegated Work never requested approval")
            await asyncio.sleep(.1)
        require(len(waiting) == 1, "Expected exactly one original approval responder")
        [work_id] = waiting
        owner = "maker" if peer else "lead"
        require(work_id in {w["id"] for w in await work(rpc, owner)}, "Approval routed to the wrong Agent")
        snapshot = (await rpc("session/active_turn", {"sessionId": work_id}))["activeTurn"]
        require(snapshot and snapshot["state"] == "waitingForInput", "Work is not waiting")
        require(not snapshot["messages"] and not snapshot["notices"], "Private Work transcript exposed")
        pending = snapshot["pendingInput"]
        require(pending["type"] == "userAction", "Expected a user action")
        action = pending["action"]
        params = action["params"]
        require(params["type"] == "sandboxApproval" and params["params"]["toolName"] == "Bash",
                "Expected the Bash approval")
        require(params["params"]["presentation"]["command"] == command, "Approval bound to wrong command")
        output = Path(params["params"]["presentation"]["cwd"]) / filename
        require(not output.exists(), "Command ran before approval")
        await refused(rpc, "session/history", {"sessionId": work_id}, {"permissionDenied", "resourceNotFound"})
        primary = await rpc("session/active_turn", {"sessionId": session})
        require(private not in json.dumps(primary) and command not in json.dumps(primary),
                "Private Work leaked to Primary")
        if decision == "allowOnce":
            # The pending approval keeps Work open without blocking the model fixture.
            await finished(rpc, session, "Starting the check.")
            steps.append(("another-question", {"action": "reply", "text": "immediate-answer"}))
            followup = await rpc("agent/send", {"agentRef": lead["agentRef"], "text": "another-question",
                                                 "clientRequestId": "followup"})
            reply = await outcome(rpc, session, followup["turnId"], "reply")
            require(reply["text"] == "immediate-answer", "Work blocked a new Primary message")
        identity = snapshot["identity"]
        response = {"type": "userActionResponse", "actionId": action["actionId"],
                    "response": {"type": "sandboxApproval", "response": "deny" if decision == "deny" else "allowOnce"}}
        await refused(rpc, "turn/input", {"identity": identity, "input": dict(response, actionId="invalid-action"),
                                         "clientRequestId": None}, {"conflict"})
        require(not output.exists(), "Invalid action executed the command")
        current = (await rpc("session/active_turn", {"sessionId": work_id}))["activeTurn"]
        require(current and current["pendingInput"]["action"]["actionId"] == action["actionId"],
                "Invalid action changed the pending request")
        if decision == "cancel":
            await rpc("session/activity", {"sessionId": session, "action": {
                "type": "cancelDelegation", "id": branches[0]["id"]}})
            await refused(rpc, "turn/input", {"identity": identity, "input": response,
                                              "clientRequestId": None}, {"conflict", "resourceNotFound"})
            require(not await delegations() and not output.exists(), "Late approval revived cancelled Work")
            continue
        await rpc("turn/input", {"identity": identity, "input": response, "clientRequestId": None})
        final = await outcome(rpc, session, turn["turnId"], "reply")
        require(final["text"] == public, "Work returned to the wrong request")
        history = await finished(rpc, session, public)
        require(private not in json.dumps(history) and command not in json.dumps(history), "Private history leaked")
        require(output.exists() == (decision == "allowOnce"), "Unexpected command side effect")
        if output.exists():
            require(output.read_text() == decision, "Wrong command output")
        require(not await delegations(), "Completed delegation still visible")
        require(not any(root["hasActiveTurn"] for root in await work(rpc, owner)), "Work did not settle")

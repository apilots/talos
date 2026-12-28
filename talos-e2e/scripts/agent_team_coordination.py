"""Exercise peer clarification, revision-bound review, and authorization through app-server."""
import json

from agent_team import IMAGE, create, work, outcome, context
from e2e_net import require


async def coordination(rpc, steps):
    lead = await create(rpc, "lead")
    maker = await create(rpc, "maker")
    reviewer = await create(rpc, "reviewer")
    other = await rpc("agentTeam/create", {"nodeId": "local", "name": "Other"})
    outside = await create(rpc, "outside", other["teamId"])
    session = lead["conversationSessionId"]

    async def send(text, kind="reply"):
        turn = await rpc("agent/send", {"agentRef": lead["agentRef"], "text": text, "clientRequestId": text})
        return turn["turnId"], await outcome(rpc, session, turn["turnId"], kind)

    def message(agent, text, purpose="request", **extra):
        return {"action": "message", "requests": [
            dict(agentId=agent, text=text, purpose=purpose, **extra)]}

    def reply(text):
        return {"action": "reply", "text": text}

    steps.extend([
        ("chain-start", message("maker", "middle-brief")),
        ("middle-brief", message("reviewer", "review-brief")),
        ("review-brief", message("maker", "clarify-color", "clarification")),
        ("clarify-color", reply("color-blue")),
        ("color-blue", reply("review-result")),
        ("review-result", reply("middle-result")),
        ("middle-result", reply("chain-final")),
    ])
    turn, result = await send("chain-start")
    require(result["text"] == "chain-final", "Missing chain answer")
    exchange = await rpc("session/activity", {"sessionId": session,
        "action": {"type": "exchange", "requestId": turn}})
    require([(m["sender"], m["recipient"], m["text"]) for m in exchange["items"]] ==
            [("lead", "maker", "middle-brief"), ("maker", "lead", "middle-result")],
            "Unexpected outer exchange or attribution")
    require(not await work(rpc, "lead") and not await work(rpc, "maker") and not await work(rpc, "reviewer"),
            "Clarification created Work")

    steps.extend([
        ("prepare-review", {"action": "assign", "tasks": [
            {"title": "Draft", "objective": "draft-v1"}]}),
        ("draft-v1", "draft-result-v1"),
        ("draft-result-v1", reply("draft-ready")),
    ])
    _, result = await send("prepare-review")
    require(result["text"] == "draft-ready", "Initial Work did not finish")
    state = {}

    def revise(text):
        [previous] = context(text)["recentWork"]
        require(previous["revision"] == 1 and previous["outcome"], "Missing initial revision")
        state["id"] = previous["workId"]
        return {"action": "continue", "tasks": [
            {"workId": state["id"], "revision": 1, "objective": "draft-v2"}]}

    steps.extend([("revise-draft", revise), ("draft-v2", "draft-result-v2"),
                  ("draft-result-v2", reply("revision-ready"))])
    _, result = await send("revise-draft")
    require(result["text"] == "revision-ready", "Revision did not finish")

    def review(text, revision):
        [previous] = context(text)["recentWork"]
        require(previous["workId"] == state["id"] and previous["revision"] == 2,
                "Unexpected current revision")
        return message("reviewer", "review-draft", review={"workId": state["id"], "revision": revision})

    steps.append(("stale-review", lambda text: review(text, 1)))
    _, failed = await send("stale-review", "failed")
    require(failed["kind"] == "failed", "Stale review was accepted")
    def inspect_review(text):
        require(state["id"] in text and '"revision":2' in text.replace(" ", ""),
                "Reviewer did not receive the selected Work revision")
        return reply("review-findings-v2")

    steps.extend([
        ("current-review", lambda text: review(text, 2)),
        ("review-draft", inspect_review),
        ("review-findings-v2", reply("review-complete")),
    ])
    turn, result = await send("current-review")
    require(result["text"] == "review-complete", "Current review did not finish")
    exchange = await rpc("session/activity", {"sessionId": session,
        "action": {"type": "exchange", "requestId": turn}})
    require(any(m["recipient"] == "reviewer" for m in exchange["items"]), "Review was not delivered")

    steps.append(("cross-team", message("outside", "forbidden-request")))
    turn, failed = await send("cross-team", "failed")
    require(failed["kind"] == "failed", "Cross-Team request was accepted")
    exchange = await rpc("session/activity", {"sessionId": session,
        "action": {"type": "exchange", "requestId": turn}})
    require(not exchange["items"], "Cross-Team content was delivered")

    uploaded = await rpc("file/upload", {"request": {"filename": "private.png", "scope": {"type": "personal"},
        "tags": [], "metadata": {}}, "dataBase64": IMAGE})
    private_id = uploaded["file"]["fileId"]
    steps.append(("unshared-file", {"action": "reply", "text": "forbidden-file", "fileIds": [private_id]}))
    turn, failed = await send("unshared-file", "failed")
    require(failed["kind"] == "failed" and private_id not in json.dumps(failed), "Unshared file was exposed")
    require(not await work(rpc, "outside"), "Cross-Team Work was created")

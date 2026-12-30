"""Exercise peer clarification, revision-bound review, and authorization through app-server."""
import json

from agent_team import IMAGE, create, work, outcome, region
from e2e_net import require


async def coordination(rpc, steps):
    lead = await create(rpc, "lead")
    maker = await create(rpc, "maker")
    await create(rpc, "reviewer")
    other = await rpc("agentTeam/create", {"nodeId": "local", "name": "Other"})
    await create(rpc, "outside", other["teamId"])
    session = lead["conversationSessionId"]

    async def send(text, kind="reply"):
        turn = await rpc("agent/send", {"agentRef": lead["agentRef"], "text": text, "clientRequestId": text})
        return turn["turnId"], await outcome(rpc, session, turn["turnId"], kind)

    def message(agent, text, purpose="request", **extra):
        return {"action": "message", "text": "Requesting a review.", "requests": [
            dict(agentId=agent, text=text, purpose=purpose, **extra)]}

    def reply(text):
        return {"action": "reply", "text": text}

    def delegate_review(prompt):
        team = region(prompt, "team")
        source = region(prompt, "source")
        require(team["agentId"] == "maker" and source["origin"] == "peer"
                and source["sender"] == source["requester"] == "lead"
                and source["ancestors"] == ["lead"], "Incorrect delegation context")
        require({p["agentId"] for p in team["peers"]} == {"lead", "reviewer"},
                "Wrong Team scope")
        return message("reviewer", "review-brief")

    def clarify(prompt):
        team = region(prompt, "team")
        source = region(prompt, "source")
        require(team["agentId"] == "maker" and source["questionFrom"] == "reviewer"
                and not region(prompt, "recent-work"), "Incorrect clarification context")
        return reply("color-blue")

    steps.extend([
        ("chain-start", message("maker", "middle-brief")),
        ("middle-brief", delegate_review),
        ("review-brief", message("maker", "clarify-color", "clarification")),
        ("clarify-color", clarify),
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
    primary = maker["conversationSessionId"]
    history = await rpc("session/history", {"sessionId": primary, "limit": 50})
    notices = [n["event"]["data"]["notice"]["content"] for t in history["data"] for n in t.get("notices", [])]
    contacts = {n["data"]["requestId"] for n in notices if n["type"] == "primaryOutcome"
                and "reviewer" in n["data"].get("agentIds", [])}
    require(all(not n["data"].get("text") for n in notices if n["type"] == "primaryOutcome"),
            "Internal coordination published a public acknowledgement")
    require(len(contacts) == 1, "An answer to a clarification opened a second exchange")
    thread = await rpc("session/activity", {"sessionId": primary,
        "action": {"type": "exchange", "requestId": contacts.pop()}})
    require([m["text"] for m in thread["items"] if "reviewer" in (m["sender"], m["recipient"])] ==
            ["review-brief", "clarify-color", "color-blue", "review-result"], "Lost clarification in peer chat")
    require(not await work(rpc, "lead") and not await work(rpc, "maker") and not await work(rpc, "reviewer"),
            "Clarification created Work")

    steps.extend([
        ("prepare-review", {"action": "assign", "text": "Preparing the draft.", "tasks": [
            {"title": "Draft", "objective": "draft-v1"}]}),
        ("draft-v1", "draft-result-v1"),
        ("draft-result-v1", reply("draft-ready")),
    ])
    _, result = await send("prepare-review")
    require(result["text"] == "draft-ready", "Initial Work did not finish")
    state = {}

    def draft_index(prompt, revision):
        [previous] = region(prompt, "recent-work")
        work_id = previous.pop("workId")
        require(work_id and previous == {"revision": revision, "title": "Draft",
                                         "projectId": None, "reviewable": True},
                "Expected only a reviewable Draft index entry without objective or outcome")
        return work_id

    def revise(prompt):
        state["id"] = draft_index(prompt, 1)
        return {"action": "continue", "text": "Revising the draft.", "tasks": [
            {"workId": state["id"], "revision": 1, "objective": "draft-v2"}]}

    steps.extend([("revise-draft", revise), ("draft-v2", "draft-result-v2"),
                  ("draft-result-v2", reply("revision-ready"))])
    _, result = await send("revise-draft")
    require(result["text"] == "revision-ready", "Revision did not finish")

    def review(prompt, revision):
        require(draft_index(prompt, 2) == state["id"], "Unexpected current Work")
        return message("reviewer", "review-draft", review={"workId": state["id"], "revision": revision})

    steps.append(("stale-review", lambda prompt: review(prompt, 1)))
    _, failed = await send("stale-review", "failed")
    require(failed["error"]["code"] == "invalidRequest", "Stale review was accepted")

    def inspect_review(prompt):
        require(region(prompt, "source")["review"] == {"workId": state["id"], "revision": 2},
                "Reviewer did not receive the selected Work revision")
        return reply("review-findings-v2")

    steps.extend([
        ("current-review", lambda prompt: review(prompt, 2)),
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
    require(failed["error"]["code"] == "invalidRequest", "Cross-Team request was accepted")
    exchange = await rpc("session/activity", {"sessionId": session,
        "action": {"type": "exchange", "requestId": turn}})
    require(not exchange["items"], "Cross-Team content was delivered")

    uploaded = await rpc("file/upload", {"request": {"filename": "private.png", "scope": {"type": "personal"},
        "tags": [], "metadata": {}}, "dataBase64": IMAGE})
    private_id = uploaded["file"]["fileId"]
    steps.append(("unshared-file", {"action": "reply", "text": "forbidden-file", "fileIds": [private_id]}))
    turn, failed = await send("unshared-file", "failed")
    require(failed["error"]["code"] == "invalidRequest" and private_id not in json.dumps(failed), "Unshared file was exposed")
    require(not await work(rpc, "outside"), "Cross-Team Work was created")

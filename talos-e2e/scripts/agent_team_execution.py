"""Exercise parallel Work admission, cancellation and peer failure through the product API."""
import asyncio
import threading
import time

from agent_team import create, finished, outcome, region, work
from e2e_net import require


async def execution(rpc, steps):
    lead = await create(rpc, "lead")
    await create(rpc, "maker")
    await create(rpc, "broken")
    session = lead["conversationSessionId"]

    async def send(text):
        return await rpc("agent/send", {"agentRef": lead["agentRef"],
                                        "text": text, "clientRequestId": text})

    def gate(entered, release, answer):
        def respond(_):
            entered.set()
            require(release.wait(15), "Model gate was not released")
            return answer
        return respond

    entered, release = threading.Event(), threading.Event()

    def results(prompt):
        require(region(prompt, "team")["agentId"] == "lead" and region(prompt, "source")["origin"] == "return",
                "Results went to the wrong Agent or lost their source")
        return region(prompt, "agent-message")

    def summarize(prompt):
        require([(r["agentId"], r["result"]) for r in results(prompt)] ==
                [("lead", "parallel-result-a"), ("lead", "parallel-result-b")],
                "The join lost a Work result")
        return {"action": "reply", "text": "parallel-complete"}

    steps.extend([
        ("parallel-start", {"action": "assign", "text": "Checking both tasks.", "tasks": [
            {"title": "Parallel A", "objective": "parallel-task-a"},
            {"title": "Parallel B", "objective": "parallel-task-b"}]}),
        ("parallel-task-a", gate(entered, release, "parallel-result-a")),
        ("parallel-task-b", gate(entered, release, "parallel-result-b")),
        ("parallel-result-a", summarize),
    ])
    turn = await send("parallel-start")
    try:
        require(await asyncio.to_thread(entered.wait, 10), "Work did not reach the model")
        ack = await outcome(rpc, session, turn["turnId"], "handoff")
        require(ack["text"] == "Checking both tasks.", "Missing public handoff")
        await finished(rpc, session, ack["text"])
        deadline = time.monotonic() + 10
        while True:
            roots = await work(rpc, "lead")
            if len(roots) == 2 and all(root["hasActiveTurn"] for root in roots):
                break
            require(time.monotonic() < deadline, "Both Work turns were not admitted")
            await asyncio.sleep(.1)
    finally:
        release.set()
    final = await outcome(rpc, session, turn["turnId"], "reply")
    require(final["text"] == "parallel-complete", "Work did not reply to the original request")
    await finished(rpc, session, "parallel-complete")
    roots = await work(rpc, "lead")
    require(len(roots) == 2 and not any(root["hasActiveTurn"] for root in roots),
            "Parallel Work did not settle")

    entered, release = threading.Event(), threading.Event()
    steps.extend([
        ("cancel-start", {"action": "assign", "text": "Starting the check.", "tasks": [
            {"title": "Cancelable", "objective": "cancel-task"}]}),
        ("cancel-task", gate(entered, release, "cancel-result")),
    ])
    cancelled_turn = await send("cancel-start")
    try:
        require(await asyncio.to_thread(entered.wait, 10), "Cancelable Work did not start")
        delegations = await rpc("session/activity", {"sessionId": session, "action": {"type": "delegations"}})
        [branch] = delegations["items"]
        count = (await rpc("session/get", {"sessionId": session}))["session"]["messageCount"]
        cancelled = await rpc("session/activity", {
            "sessionId": session, "action": {"type": "cancelDelegation", "id": branch["id"]}})
        require(not cancelled["items"], "Cancelled Work still has a live delegation")
    finally:
        release.set()
    require(not any(root["hasActiveTurn"] for root in await work(rpc, "lead")),
            "Cancelled Work still has an active Turn")

    await outcome(rpc, session, cancelled_turn["turnId"], "stopped")
    await finished(rpc, session, "Starting the check.")
    require((await rpc("session/get", {"sessionId": session}))["session"]["messageCount"] == count,
            "Stopping Work dropped the public handoff from the message count")
    previous = await work(rpc, "lead")
    steps.append(("missing-public-text", {"action": "assign", "text": " ", "tasks": [
        {"title": "Invalid", "objective": "must-not-start"}]}))
    invalid = await send("missing-public-text")
    failed = await outcome(rpc, session, invalid["turnId"], "failed")
    require(failed["error"]["code"] == "invalidRequest" and len(await work(rpc, "lead")) == len(previous),
            "An empty public acknowledgement started Work")

    def failure_summary(prompt):
        records = results(prompt)
        require([(r["agentId"], r["status"]) for r in records] ==
                [("maker", "completed"), ("broken", "failed")], "Peer statuses were lost")
        require(records[0]["result"] == "peer-success", "Missing successful result")
        return {"action": "reply", "text": "failure-reported"}

    steps.extend([
        ("failure-start", {"action": "message", "text": "Asking both reviewers.", "requests": [
            {"agentId": "maker", "text": "peer-good"},
            {"agentId": "broken", "text": "peer-bad"}]}),
        ("peer-good", {"action": "reply", "text": "peer-success"}),
        ("peer-bad", "invalid decision"),
        ("peer-success", failure_summary),
    ])
    turn = await send("failure-start")
    reply = await outcome(rpc, session, turn["turnId"], "reply")
    require(reply["text"] == "failure-reported", "Wrong final reply")

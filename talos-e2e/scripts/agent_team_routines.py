"""Run a Goal through Work and verify Routine ownership in the Primary Session."""
from agent_team import create, finished, region, work
from e2e_net import require


async def routines(rpc, steps):
    lead = await create(rpc, "lead")
    session = lead["conversationSessionId"]
    steps.append(("initialize-agent", {"action": "reply", "text": "agent-ready"}))
    await rpc("agent/send", {"agentRef": lead["agentRef"], "text": "initialize-agent",
                             "clientRequestId": "initialize"})
    await finished(rpc, session, "agent-ready")

    async def execute(target, action, **params):
        return await rpc("automation/execute", {"sessionId": session, "action": {
            "target": target, "action": {"type": action, **params}}})

    def wake(prompt):
        routine = region(prompt, "routine")
        require(region(prompt, "source")["origin"] == "routine" and routine["kind"] == "goal"
                and "goalEvidence" in routine["instruction"] and "objective" not in routine
                and prompt.findtext("agent-message") == "routine-objective"
                and "".join(prompt.itertext()).count("routine-objective") == 1,
                "Expected one Goal objective in the Routine wake message")
        return {"action": "assign", "tasks": [{"title": "Verify Routine", "objective": "routine-inspect"}]}

    def complete(prompt):
        routine = region(prompt, "routine")
        require(region(prompt, "source")["origin"] == "return"
                and "goalEvidence" in routine["instruction"] and routine["objective"] == "routine-objective"
                and "".join(prompt.itertext()).count("routine-objective") == 1,
                "Work return lost the active Goal context")
        return {"action": "reply", "text": "routine-finished", "goalEvidence": "verified-result"}

    steps.extend([
        ("routine-objective", wake),
        ("routine-inspect", "verified-result"),
        ("verified-result", complete),
    ])
    await execute("goal", "create", objective="routine-objective")
    await finished(rpc, session, "routine-finished")
    goal = (await rpc("automation/read", {"sessionId": session}))["goal"]
    require(goal["status"] == "complete" and len(await work(rpc, "lead")) == 1,
            "Goal did not settle after Work returned")
    await execute("goal", "clear", goalId=goal["id"])

    await execute("loop", "create", prompt="Check queue", schedule={"type": "fixedInterval", "minutes": 60})
    [loop] = (await rpc("automation/read", {"sessionId": session}))["loops"]
    await execute("loop", "stop", loopId=loop["id"])
    require(not (await rpc("automation/read", {"sessionId": session}))["loops"], "Stopped Loop still active")

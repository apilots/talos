"""Exercise Team management and ownership transfer through the product API."""
from agent_team import create, agent_ref, refused, finished, work
from e2e_net import require


def revision(agent):
    return agent["metadata"]["metadataRevision"]


async def management(rpc, steps):
    default, = [t for t in (await rpc("agentTeam/list", {"nodeId": "local"}))["data"] if t["isDefault"]]
    require(default["name"] == "Talos", "Unexpected default Team")
    team = await rpc("agentTeam/create", {"nodeId": "local", "teamId": "research", "name": "Research"})
    require(not team["isDefault"] and team["teamId"] == "research", "Team creation failed")
    alpha = await create(rpc, "alpha", default["teamId"])
    beta = await create(rpc, "beta", default["teamId"])
    require(alpha["role"] == "leader" and beta["role"] == "member", "Initial roles differ")

    update = {"agentRef": beta["agentRef"], "expectedDefinitionRevision": beta["definitionRevision"],
              "expectedMetadataRevision": revision(beta), "name": "Beta updated", "enabled": False,
              "description": "Updated member", "avatar": {"type": "preset", "shape": "orbit", "color": "mint"}}
    changed = (await rpc("agent/update", update))["summary"]
    require(not changed["enabled"] and changed["name"] == "Beta updated", "Agent update failed")
    await refused(rpc, "agent/update", dict(update, name="Stale change"), {"conflict"})
    update.update(expectedDefinitionRevision=changed["definitionRevision"],
                  expectedMetadataRevision=revision(changed), enabled=True)
    beta = (await rpc("agent/update", update))["summary"]
    require(beta["enabled"] and beta["teamId"] == default["teamId"], "Agent binding changed")
    await refused(rpc, "agent/delete", {"agentRef": alpha["agentRef"],
                  "expectedDefinitionRevision": alpha["definitionRevision"]}, {"conflict"})

    session = alpha["conversationSessionId"]
    steps.extend([
        ("management-task", {"action": "assign", "text": "Starting the task.", "tasks": [
            {"title": "Ownership check", "objective": "private-management-work"}]}),
        ("private-management-work", "management-result"),
        ("management-result", {"action": "reply", "text": "management-complete"}),
    ])
    await rpc("agent/send", {"agentRef": alpha["agentRef"], "clientRequestId": "management-work",
                             "text": "management-task"})
    await finished(rpc, session, "management-complete")
    roots = await work(rpc, "alpha")
    require(len(roots) == 1 and not roots[0]["hasActiveTurn"], "Work was not completed")

    goal = await rpc("automation/execute", {"sessionId": session, "action": {
        "target": "goal", "action": {"type": "create", "objective": "Ownership goal"}}})
    goal_id = goal["createdObject"]["goalId"]
    paused = await rpc("automation/execute", {"sessionId": session, "action": {
        "target": "goal", "action": {"type": "pause", "goalId": goal_id}}})
    require(paused["snapshot"]["goal"]["status"] == "paused", "Goal did not pause")

    move = {"agentRef": alpha["agentRef"], "expectedMetadataRevision": revision(alpha),
            "targetTeamId": team["teamId"]}
    await refused(rpc, "agent/moveTeam", move, {"invalidRequest", "conflict"})
    moved = await rpc("agent/moveTeam", dict(move, successorAgentId="beta",
                      expectedSuccessorRevision=revision(beta)))
    alpha, beta = moved["agent"], moved["newSourceLeader"]
    require(alpha["role"] == beta["role"] == "leader" and alpha["teamId"] == team["teamId"]
            and beta["teamId"] == default["teamId"], "Leader move or succession failed")
    require(len(await work(rpc, "alpha")) == 1, "Move lost Work ownership")
    require((await rpc("automation/read", {"sessionId": session}))["goal"]["id"] == goal_id,
            "Move lost the Goal")
    gamma = await create(rpc, "gamma", team["teamId"])
    require(gamma["role"] == "member", "Destination membership incorrect")
    members = (await rpc("agent/list", {"nodeId": "local", "teamId": team["teamId"]}))["data"]
    require([a["agentRef"]["agentId"] for a in members] == ["alpha", "gamma"], "Team listing order differs")

    merge = {"agentRef": alpha["agentRef"], "expectedMetadataRevision": revision(alpha),
             "successorAgentId": "gamma", "expectedSuccessorRevision": revision(gamma)}
    preview = await rpc("agent/merge", dict(merge, confirm=False))
    require(not preview["committed"] and not preview["conflicts"] and preview["workCount"] == 1
            and preview["routineCount"] == 1 and session in preview["historySessionIds"], "Invalid merge preview")
    receipt = await rpc("agent/merge", dict(merge, confirm=True))
    require(receipt["committed"] and receipt["leaderAgentId"] == "gamma", "Merge failed")
    require(await rpc("agent/merge", dict(merge, confirm=True)) == receipt, "Merge replay changed")
    inherited = await rpc("agent/read", {"agentRef": agent_ref("gamma")})
    require(session in inherited["inheritedSessionIds"] and inherited["summary"]["role"] == "leader",
            "Successor did not inherit the Primary")
    transferred = await work(rpc, "gamma")
    require([r["id"] for r in transferred] == [roots[0]["id"]] and not await work(rpc, "alpha"),
            "Work ownership did not transfer")
    goal_snapshot = await rpc("automation/read", {"sessionId": inherited["summary"]["conversationSessionId"]})
    require(goal_snapshot["goal"]["id"] == goal_id and goal_snapshot["goal"]["status"] == "paused",
            "Goal ownership did not transfer")
    await finished(rpc, session, "management-complete")
    disposable = await create(rpc, "disposable", default["teamId"])
    await rpc("agent/delete", {"agentRef": disposable["agentRef"],
              "expectedDefinitionRevision": disposable["definitionRevision"]})
    await refused(rpc, "agent/read", {"agentRef": disposable["agentRef"]}, {"resourceNotFound"})

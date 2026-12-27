"""Exercise Agent coordination through the real app-server. Only model responses are scripted."""
import asyncio
import base64
import json
import os
from pathlib import Path
import sys
import tempfile

import yaml

from app_server_client import TIMEOUT, Refused, client
from automation_model_fixture import MockLlmServer, PROVIDER, prepare
from e2e_net import require
from mock_common import _role_texts

ROOT = Path(__file__).resolve().parents[2]


IMAGE = base64.b64encode((ROOT / "talos-e2e/fixtures/file-attachment.png").read_bytes()).decode()


def agent_ref(name):
    return {"nodeId": "local", "agentId": name}


async def create(rpc, name, team=None):
    info = await rpc("agent/create", {
        "agentRef": agent_ref(name), "name": name, "enabled": True,
        "providerKind": "kernel", "teamId": team, "description": name,
        "avatar": {"type": "preset", "shape": "orbit", "color": "blue"},
    })
    return info["summary"]


async def refused(rpc, method, params, codes):
    try:
        await rpc(method, params)
    except Refused as error:
        require(error.args[0]["code"] in codes, f"{method}: {error}")
        return
    raise AssertionError(f"Unexpected success for {method}")


async def work(rpc, agent):
    page = await rpc("session/list", {"nodeId": "local", "boundAgentId": agent, "kind": "work"})
    return page["sessions"]


async def finished(rpc, session, answer):
    async with asyncio.timeout(TIMEOUT):
        while True:
            history = await rpc("session/history", {"sessionId": session, "limit": 20})
            replies = [m for turn in history["data"] for m in turn["result"]["result"]["messages"]
                       if m["role"] == "agent" and answer in json.dumps(m)]
            if replies:
                require(len(replies) == 1, "Duplicate final reply")
                return history
            await asyncio.sleep(.1)


async def lifecycle(rpc, steps):
    teams = (await rpc("agentTeam/list", {"nodeId": "local"}))["data"]
    [default] = [t for t in teams if t["isDefault"]]
    other = await rpc("agentTeam/create", {"nodeId": "local", "name": "Other"})
    leader = await create(rpc, "lead")
    member = await create(rpc, "maker")
    outsider = await create(rpc, "outside", other["teamId"])
    require(leader["teamId"] == member["teamId"] == default["teamId"], "Default Team mismatch")
    require([a["role"] for a in (leader, member, outsider)] == ["leader", "member", "leader"],
            "Each Team must have one initial leader")
    request = {"agentRef": leader["agentRef"], "expectedLeaderRevision": leader["metadata"]["metadataRevision"],
               "successorAgentId": "outside", "expectedSuccessorRevision": outsider["metadata"]["metadataRevision"]}
    await refused(rpc, "agent/handoff", request, {"invalidRequest", "conflict"})
    request.update(successorAgentId="maker", expectedSuccessorRevision=member["metadata"]["metadataRevision"])
    result = await rpc("agent/handoff", request)
    require(result["newLeader"]["role"] == "leader" and result["previousLeader"]["role"] == "member",
            "Handoff did not exchange roles")
    steps.append(("simple-question", {"action": "reply", "text": "simple-answer"}))
    send = {"agentRef": leader["agentRef"], "text": "simple-question", "clientRequestId": "direct"}
    started = await rpc("agent/send", send)
    session = leader["conversationSessionId"]
    await finished(rpc, session, "simple-answer")
    require((await rpc("agent/send", send))["turnId"] == started["turnId"], "Retry started another Turn")
    require(not await work(rpc, "lead"), "Direct answer created Work")
    await refused(rpc, "agent/send", dict(send, text="changed"), {"idempotencyConflict"})
    transfer = {"agentRef": leader["agentRef"], "successorAgentId": "maker",
                "expectedMetadataRevision": result["previousLeader"]["metadata"]["metadataRevision"],
                "expectedSuccessorRevision": result["newLeader"]["metadata"]["metadataRevision"]}
    preview = await rpc("agent/merge", dict(transfer, confirm=False))
    require(not preview["committed"] and session in preview["historySessionIds"], "Invalid transfer preview")
    merged = await rpc("agent/merge", dict(transfer, confirm=True))
    require(merged["committed"] and merged["leaderAgentId"] == "maker", "Transfer did not commit")
    info = await rpc("agent/read", {"agentRef": member["agentRef"]})
    require(session in info["inheritedSessionIds"], "Missing inherited Primary")
    await finished(rpc, session, "simple-answer")


async def collaboration(rpc, steps):
    lead = await create(rpc, "lead")
    await create(rpc, "maker")
    session = lead["conversationSessionId"]
    upload = await rpc("file/upload", {"request": {"filename": "test.png", "scope": {"type": "personal"},
                                                  "tags": [], "metadata": {}}, "dataBase64": IMAGE})
    file_id = upload["file"]["fileId"]
    steps.extend([
        ("delegate-image", {"action": "message", "requests": [
            {"agentId": "maker", "purpose": "request", "text": "inspect-image", "fileIds": [file_id]}]}),
        ("inspect-image", {"action": "assign", "tasks": [
            {"objective": "private-image-task", "title": "Check image", "fileIds": [file_id]}]}),
        ("private-image-task", "private-result"),
        ("private-result", {"action": "reply", "text": "peer-summary"}),
        ("peer-summary", {"action": "reply", "text": "public-answer"}),
    ])
    async def send_image(text):
        return await rpc("turn/start", {"nodeId": "local", "sessionId": session, "input": {"content": [
            {"type": "text", "text": text}, {"type": "file", "fileId": file_id}]}})

    turn = await send_image("delegate-image")
    history = await finished(rpc, session, "public-answer")
    require("private-" not in json.dumps(history), "Work leaked into Primary")
    [root] = await work(rpc, "maker")
    require(root["title"] == "Check image" and not root["hasActiveTurn"], "Unexpected Work state")
    require(not await work(rpc, "lead"), "Peer Work attributed to sender")
    await refused(rpc, "session/history", {"sessionId": root["id"]}, {"permissionDenied", "resourceNotFound"})
    action = {"type": "exchange", "requestId": turn["turnId"]}
    exchange = await rpc("session/activity", {"sessionId": session, "action": action})
    require([m["text"] for m in exchange["items"]] == ["inspect-image", "peer-summary"], "Wrong exchange")
    steps.extend([
        ("return-image", {"action": "message", "requests": [
            {"agentId": "maker", "purpose": "request", "text": "send-back", "fileIds": [file_id]}]}),
        ("send-back", {"action": "reply", "text": "image-returned", "fileIds": [file_id]}),
        ("image-returned", {"action": "reply", "text": "image-delivered", "fileIds": [file_id]}),
    ])
    returned = await send_image("return-image")
    history = await finished(rpc, session, "image-delivered")
    notices = [n["event"]["data"]["notice"]["content"] for t in history["data"] for n in t.get("notices", [])]
    [reply] = [n["data"] for n in notices if n["type"] == "primaryOutcome"
               and n["data"]["requestId"] == returned["turnId"] and n["data"]["kind"] == "reply"]
    require(reply["fileIds"] == [file_id], "Reply lost the returned attachment")
    return session, action, exchange


async def topics(rpc, steps):
    lead = await create(rpc, "lead")

    def resume(text):
        context = json.loads(text.rsplit("Verified context: ", 1)[1].splitlines()[0])
        [previous] = context["recentWork"]
        require(previous["revision"] == 1, "Unexpected revision")
        return {"action": "continue", "tasks": [{"workId": previous["workId"], "revision": 1,
                                                 "objective": "private-followup"}]}

    async def ask(topic, decision):
        steps.extend([(topic, decision), ("private-" + topic, "result-" + topic),
                      ("result-" + topic, {"action": "reply", "text": "done-" + topic})])
        await rpc("agent/send", {"agentRef": lead["agentRef"], "text": topic, "clientRequestId": topic})
        await finished(rpc, lead["conversationSessionId"], "done-" + topic)
        return {item["id"] for item in await work(rpc, "lead")}

    def assign(topic):
        return {"action": "assign", "tasks": [{"title": topic, "objective": "private-" + topic}]}

    first = await ask("proposal", assign("proposal"))
    require(len(first) == 1 and await ask("followup", resume) == first, "Follow-up lost the Work Session")
    last = await ask("audit", assign("audit"))
    require(first < last and len(last) == 2, "Independent topic did not get its own Work Session")


async def run(case, binary, env, steps):
    async with client(binary, env, case) as (rpc, _):
        replay = await {"lifecycle": lifecycle, "collaboration": collaboration, "topics": topics}[case](rpc, steps)
    if replay:
        session, action, exchange = replay
        async with client(binary, env, "reopen") as (rpc, _):
            require(await rpc("session/activity", {"sessionId": session, "action": action}) == exchange,
                    "Completed exchange lost on restart")
            await finished(rpc, session, "public-answer")


def main(case):
    steps = []

    def handle(req):
        body = req["body"]
        if not body.get("stream"):
            return {"text": '{"operation":"noop"}'}
        marker, answer = steps.pop(0)
        text = _role_texts(body, "user")[-1]
        if callable(answer):
            answer = answer(text)
        require(marker in text, f"Expected {marker} in latest input")
        if marker in {"delegate-image", "inspect-image", "private-image-task", "return-image", "send-back", "image-returned"}:
            if isinstance(answer, dict):
                item = (answer.get("requests") or answer.get("tasks") or [answer])[0]
                require(item["fileIds"][0] in text, f"Model cannot select attachment at {marker}")
            require("data:image/png;base64," + IMAGE in json.dumps(body["messages"][-1]), f"Image missing at {marker}")
        return {"text": answer if isinstance(answer, str) else json.dumps({"v": 1, **answer})}

    with tempfile.TemporaryDirectory(dir=os.environ["TALOS_E2E_TMP_ROOT"]) as home, MockLlmServer(handle) as model:
        config = Path(home) / "talos.yaml"
        prepare(ROOT / "conf/talos-dev.yaml", config, model.port)
        doc = yaml.safe_load(config.read_text())
        doc["agent"]["kernel"]["plugins"]["sources"] = []
        doc["llm"]["custom_providers"][PROVIDER]["models"][0]["input"] = ["text", "image"]
        config.write_text(yaml.safe_dump(doc))
        env = dict(HOME=home, TALOS_HOME=home, TALOS_CONFIG=str(config), PATH=os.defpath, TALOS_RESOURCE_DIR=str(ROOT))
        asyncio.run(run(case, os.environ["TALOS_E2E_APP_SERVER_BIN"], env, steps))
        require(not steps, f"Missing decisions: {len(steps)}")
    print(f"PASS Agent Team {case}")


if __name__ == "__main__":
    main(sys.argv[1])

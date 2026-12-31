"""Ordered automation and follow-up examples for the shared RPC drivers."""


def flows(pairs):
    return _automation(pairs) | _swarm(pairs) | _queue(pairs)


def _automation(pairs):
    session = pairs["automation/read"]["params"]
    empty = session | {"loops": []}
    now = 1_735_560_000
    base = session | {"createdAt": now, "updatedAt": now, "status": "active"}

    def read(snapshot):
        return "automation/read", session, snapshot

    def execute(target, action, snapshot, **result):
        params = session | {"action": {"target": target, "action": action}}
        return "automation/execute", params, {"effect": "applied", "snapshot": snapshot, **result}

    def goal_action(kind, state, **fields):
        action = {"type": kind, "goalId": goal["id"], **fields}
        return execute("goal", action, empty | {"goal": state} if state else empty)

    goal = base | {
        "id": "goal_review",
        "objective": "Review the release notes",
        "objectiveRevision": 1,
        "tokensUsed": 0,
        "tokenBudget": 8000,
    }
    edited = goal | {
        "objective": "Review the release notes and verify links",
        "objectiveRevision": 2,
        "updatedAt": now + 1,
    }
    paused = goal | {"status": "paused", "pauseReason": "userPaused", "updatedAt": now + 1}
    resumed = goal | {"updatedAt": now + 2}
    loop = base | {
        "id": "loop_build",
        "configRevision": 1,
        "prompt": "Check build status",
        "schedule": {"type": "fixedInterval", "minutes": 15},
        "nextDueAt": now + 10,
    }
    changes = {
        "prompt": "Check failed builds",
        "schedule": {"type": "fixedInterval", "minutes": 30},
    }
    revised = loop | changes | {"configRevision": 2, "updatedAt": now + 1}
    stopped = {k: v for k, v in revised.items() if k != "nextDueAt"} | {
        "status": "stopped",
        "stopReason": "userStopped",
        "updatedAt": now + 2,
    }
    return {
        "goal-create-and-edit": [
            execute(
                "goal",
                {
                    "type": "create",
                    "objective": goal["objective"],
                    "tokenBudget": goal["tokenBudget"],
                },
                empty | {"goal": goal},
                createdObject={"type": "goal", "goalId": goal["id"]},
            ),
            goal_action(
                "edit",
                edited,
                expectedRevision=goal["objectiveRevision"],
                objective=edited["objective"],
            ),
            read(empty | {"goal": edited}),
        ],
        "goal-pause-resume-clear": [
            read(empty | {"goal": goal}),
            goal_action("pause", paused),
            goal_action("resume", resumed),
            goal_action("clear", None),
            read(empty),
        ],
        "loop-edit-stop-history": [
            read(session | {"loops": [loop]}),
            execute(
                "loop",
                {
                    "type": "edit",
                    "loopId": loop["id"],
                    "expectedRevision": loop["configRevision"],
                    **changes,
                },
                session | {"loops": [revised]},
            ),
            execute("loop", {"type": "stop", "loopId": loop["id"]}, empty),
            (
                "automation/list",
                session | {"scope": "ended", "limit": 10},
                {"data": [{"type": "loop", "loopTask": stopped}]},
            ),
        ],
    }


def _swarm(pairs):
    lookup = pairs["swarm/get"]["params"]
    members = [
        {
            "memberId": role,
            "name": role.title(),
            "role": role,
            "responsibility": task,
            "dependsOn": deps,
        }
        for role, task, deps in [
            ("worker", "Collect release notes", []),
            ("verifier", "Check links", ["worker"]),
            ("integrator", "Assemble the report", ["worker", "verifier"]),
        ]
    ]
    pending = pairs["swarm/get"]["response"] | {
        "objective": "Review the release",
        "reservations": [],
        "progress": [],
        "latestSeq": 0,
        "revision": {"objectiveRevision": 1, "planRevision": 1},
        "plan": {
            "costWarning": "Three agent runs",
            "members": members,
            "successCriteria": ["Links verified"],
        },
    }
    confirm = {
        "taskId": lookup["taskId"],
        "clientRequestId": "confirm-review",
        "action": "confirm",
        "expectedRevision": pending["revision"],
    }
    member_ids = sorted(m["memberId"] for m in members)
    active = pending | {
        "status": "active",
        "reservations": [
            {"memberId": member_id, "assignmentId": f"assignment-{i}"}
            for i, member_id in enumerate(member_ids)
        ],
        "progress": [{"memberId": member_id, "state": "pending"} for member_id in member_ids],
    }
    return {
        "swarm-confirm-plan": [
            ("swarm/get", lookup, pending),
            ("swarm/decide", {"sessionId": lookup["sessionId"], "decision": confirm}, active),
            ("swarm/get", lookup, active),
        ]
    }


def _queue(pairs):
    session = pairs["messageQueue/list"]["params"]

    def message(key, text):
        return {
            "id": key,
            "input": {"content": [{"type": "text", "text": text}]},
            "source": {"type": "user"},
        }

    def queue(method, revision, messages, **params):
        snapshot = {"maxMessages": 10, "messages": messages, "revision": revision}
        return "messageQueue/" + method, session | params, snapshot

    first = message("msg-1", "Collect build logs")
    second = message("msg-2", "Review test failures")
    edited = message(first["id"], "Collect only failed build logs")
    both = [first, second]
    add = queue("add", 1, [first], input=first["input"])
    add_second = queue("add", 2, both, input=second["input"])
    receipt = session | {
        "turnId": "turn-review",
        "messageId": first["id"],
        "requestId": "start-review",
        "status": "accepted",
    }
    identity = session | {"turnId": receipt["turnId"]}
    steer = (
        "turn/input",
        {
            "identity": identity,
            "clientRequestId": "steer-review",
            "input": {"type": "queuedMessage", "messageId": second["id"]},
        },
        {"identity": identity, "requestId": "steer-review", "messageId": second["id"]},
    )
    return {
        "queue-add-and-list": [queue("list", 0, []), add, add_second, queue("list", 2, both)],
        "queue-edit-in-place": [
            add,
            add_second,
            queue("update", 3, [edited, second], messageId=first["id"], input=edited["input"]),
            queue("list", 3, [edited, second]),
        ],
        "queue-reorder": [
            add,
            add_second,
            queue("reorder", 3, both[::-1], messageIds=[second["id"], first["id"]]),
            queue("list", 3, both[::-1]),
        ],
        "queue-delete-selected": [
            add,
            add_second,
            queue("delete", 3, [second], messageId=first["id"]),
            queue("list", 3, [second]),
        ],
        "queue-start-and-steer": [
            add,
            add_second,
            ("messageQueue/start", session | {"messageId": first["id"]}, receipt),
            queue("list", 3, [second]),
            steer,
            queue("list", 4, []),
        ],
    }

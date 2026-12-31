"""Ordered Agent Team conversations and replies to delegated user actions."""


def flows(pairs):
    primary = "primary-lead"
    lead = {"nodeId": pairs["agent/send"]["params"]["agentRef"]["nodeId"], "agentId": "lead"}
    summary = pairs["agent/list"]["response"]["data"][0]
    members = [
        summary
        | {
            "agentRef": lead | {"agentId": name},
            "name": name.title(),
            "system": False,
            "teamId": "release",
            "role": "leader" if name == "lead" else "member",
            "conversationSessionId": f"primary-{name}",
        }
        for name in ("lead", "reviewer", "writer")
    ]

    def send(key, text):
        params = {"agentRef": lead, "clientRequestId": key, "text": text}
        receipt = pairs["agent/send"]["response"] | {
            "sessionId": primary,
            "requestId": f"req-{key}",
            "messageId": f"msg-{key}",
            "turnId": f"turn-{key}",
            "status": "accepted",
        }
        return "agent/send", params, receipt

    def activity(action, result):
        return "session/activity", {"sessionId": primary, "action": action}, result

    def branches(*items, completed=(), cancel=None):
        action = {"type": "cancelDelegation", "id": cancel} if cancel else {"type": "delegations"}
        result = {"type": "delegations", "items": list(items)}
        if completed:
            result["completedIds"] = list(completed)
        return activity(action, result)

    def exchange(*items):
        return activity(
            {"type": "exchange", "requestId": review["requestId"]},
            {"type": "exchange", "items": list(items)},
        )

    dispatch = send("review", "Ask the reviewer to verify the release notes.")
    review = {
        "agentId": "reviewer",
        "id": "verify",
        "requestId": dispatch[2]["turnId"],
        "queued": False,
    }
    write = review | {"agentId": "writer", "id": "edit"}
    queued = write | {"queued": True}
    request = {"sender": "lead", "recipient": "reviewer", "text": "Verify the release notes."}
    reply = {"sender": "reviewer", "recipient": "lead", "text": "All links resolve."}
    both = send("review", "Ask the reviewer to check links and the writer to edit the notes.")
    done = branches(completed=[review["id"]])
    waiting = review | {"waitingSessionIds": ["work-verify"]}

    def answer(action_id, response):
        # The pending turn and action are supplied by the caller's existing notification.
        identity = {"sessionId": waiting["waitingSessionIds"][0], "turnId": "turn-verify"}
        request_id = f"reply-{action_id}"
        params = {
            "identity": identity,
            "clientRequestId": request_id,
            "input": {"type": "userActionResponse", "actionId": action_id, "response": response},
        }
        receipt = {"identity": identity, "requestId": request_id, "messageId": f"msg_action_{action_id}"}
        return "turn/input", params, receipt

    allow = {"type": "sandboxApproval", "response": "allowOnce"}
    scope = {"type": "question", "response": {"type": "freeForm", "text": "Check public links only."}}
    return {
        "team-dispatch": [
            ("agent/list", pairs["agent/list"]["params"] | {"teamId": "release"}, {"data": members}),
            dispatch,
            branches(review),
            exchange(request),
        ],
        "team-continue-chat": [
            dispatch,
            branches(review),
            send("follow-up", "While the review runs, summarize the changes for customers."),
            branches(review),
            done,
        ],
        "team-report-back": [
            dispatch,
            branches(review),
            exchange(request),
            exchange(request, reply),
            done,
        ],
        "team-multiple-branches": [
            both,
            branches(review, queued),
            branches(review, write),
            branches(write, completed=[review["id"]]),
            branches(completed=[review["id"], write["id"]]),
        ],
        "team-cancel-branch": [
            both,
            branches(review, queued),
            branches(review, cancel=queued["id"]),
            branches(review),
            done,
        ],
        "team-approve-work": [
            dispatch,
            branches(waiting),
            answer("run-checker", allow),
            branches(review),
            done,
        ],
        "team-answer-question": [
            dispatch,
            branches(review),
            branches(waiting),
            answer("link-scope", scope),
            branches(review),
            exchange(request, reply),
            done,
        ],
        "team-consecutive-approvals": [
            dispatch,
            branches(waiting),
            answer("read-notes", allow),
            branches(review),
            branches(waiting),
            answer("run-checker", allow),
            branches(review),
            done,
        ],
    }

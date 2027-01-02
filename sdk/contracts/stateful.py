"""Shared positive schedules. Only the fixture server receives the expected observations."""

from functools import lru_cache
import positive

RESUME = "history-and-timeline-resume"


def event_id(seq):
    return f"ev_{seq:020d}"


def schedules():
    # Each break has one or more replay pages and a subsequent live stream.
    return {
        RESUME: ([1], [([[1, 2]], [3])]),
        "timeline-overlapping-window": ([1, 2], [([[1, 2, 3]], [4])]),
        "timeline-paged-backlog": ([1], [([[1, 2], [3, 4]], [5])]),
        "timeline-empty-replay": ([1], [([[]], [2])]),
        "timeline-two-reconnects": ([1], [([[1, 2]], [3]), ([[3, 4]], [5])]),
        "timeline-live-rejoin": ([1, 2], [([[3, 4]], [4, 5])]),
    }


def timeline(first, breaks):
    streams = [first]
    pages = []
    for batch, live in breaks:
        cursor = event_id(streams[-1][-1])
        high = max([streams[-1][-1], *batch[-1]])
        for i, page in enumerate(batch):
            # A page token must never become the live stream cursor.
            next_cursor = f"page-{len(pages)}" if i + 1 < len(batch) else None
            pages.append((cursor, page, high, next_cursor))
            cursor = next_cursor
        streams.append(live)
    return dict(
        streams=streams, pages=pages, expectedEventIds=[event_id(i) for i in range(1, streams[-1][-1] + 1)]
    )


def conversations(pairs):
    one, two = "session/one", "session/two"

    def send(key, sid=one):
        params = {"sessionId": sid, "clientRequestId": key, "input": {"type": "text", "text": key}}
        return "session/send", params, {"messageId": f"msg-{key}", "turn": {"sessionId": sid, "turnId": key}}

    def history(*calls):
        rows = []
        for i, (_, _, receipt) in enumerate(calls, 1):
            row = pairs["session/history"]["response"]["data"][0]
            rows.append(
                row
                | {
                    "identity": receipt["turn"],
                    "notices": [],
                    "precedingNotices": [],
                    "completedEventSeq": i,
                    "completedAt": i,
                }
            )
        return "session/history", {"sessionId": rows[0]["identity"]["sessionId"], "limit": 10}, {"data": rows}

    def read(sid, **changes):
        session = pairs["session/get"]["response"]["session"] | {"id": sid} | changes
        return "session/get", {"sessionId": sid}, {"session": session}

    def rename(sid, title):
        _, params, response = read(sid, title=title)
        return "session/patch", params | {"title": title}, response

    a, b, c = send("first"), send("second"), send("other", two)
    fork = (
        "session/fork",
        pairs["session/fork"]["params"] | {"atTurnId": a[2]["turn"]["turnId"]},
        pairs["session/fork"]["response"] | {"id": two},
    )
    return {
        "session-fork-and-open": [a, history(a), fork, read(fork[2]["id"], projectId=fork[2]["projectId"])],
        "session-two-turns": [a, history(a), b, history(a, b)],
        "session-reenter": [a, history(a), read(one), history(a)],
        "session-rename": [read(one), rename(one, "Review"), read(one, title="Review")],
        "parallel-sessions": [[a, c], [history(a), history(c)]],
        "parallel-follow-ups": [[a, b], history(a, b)],
        "parallel-reverse-return": [[a, c], history(c), history(a)],
        "parallel-session-isolation": [
            [rename(one, "Left"), rename(two, "Right")],
            [read(two, title="Right"), read(one, title="Left")],
        ],
    }


@lru_cache
def flows():
    from automation_flows import flows as automation
    from team_flows import flows as team

    pairs = positive.pairs()
    result = {}
    for group in (conversations, automation, team):
        for name, steps in group(pairs).items():
            if name in result or len(steps) < 2:
                raise ValueError(f"Invalid flow {name}")
            result[name] = [step if isinstance(step, list) else [step] for step in steps]
    return result


@lru_cache
def operations():
    return {op for flow in flows().values() for wave in flow for op, _, _ in wave}


def expand(behavior):
    scenarios = list(behavior["scenarios"])
    directory = next(s for s in scenarios if s["id"] == "account-directory")
    for name, identity in directory.get("loginVariants", {}).items():
        scenarios.append(dict(directory, id=name, loginIdentity=identity))
    original = next(s for s in scenarios if s["id"] == RESUME)
    scenarios.remove(original)
    for name, args in schedules().items():
        scenarios.append(dict(original, id=name, **timeline(*args)))
    for name, steps in flows().items():
        scenarios.append(
            dict(
                id=name,
                steps=steps,
                targetComputer="computer-a",
                sessionId="session/one",
                profiles=["remote_client"],
            )
        )
    return dict(behavior, scenarios=scenarios)


def expected_reads(sid):
    if sid == "write-uncertain-reconcile":
        return [("turn/start", 0, None), ("session/active_turn", 200, None)]
    expected = [("session/history", 200, None), ("stream/sessionEvents", 200, event_id(0))]
    for cursor, _, high, more in timeline(*schedules()[sid])["pages"]:
        expected.append(("timeline/recover", 200, cursor))
        if not more:
            expected.append(("stream/sessionEvents", 200, event_id(high)))
    return expected


def check_reads(scenario, trace, rust):
    """Check the same ordered transport evidence live and at aggregation."""
    session = scenario["sessionId"]
    root = f"/v1/sessions/{session}"
    paths = {
        ("GET", root + "/history"): "session/history",
        ("GET", root + "/events"): "stream/sessionEvents",
        ("GET", root + "/timeline/recovery"): "timeline/recover",
        ("GET", root + "/active-turn"): "session/active_turn",
        ("POST", "/v1/turns/start"): "turn/start",
    }
    observed = []
    for record in trace:
        key = record.get("method"), record.get("path")
        if rust and key == ("POST", "/v1/app/request"):
            body = record.get("body") or {}
            op = body.get("method")
            params = body.get("params") or {}
            if params.get("sessionId") != session or op == "stream/sessionEvents":
                return "Unexpected RPC scope"
            cursor = params.get("afterEventId")
        else:
            op = paths.get(key)
            cursor = record.get("query", {}).get("after_event_id")
        if op == "stream/sessionEvents":
            if "text/event-stream" not in record.get("headers", {}).get("accept", ""):
                return "Missing SSE Accept header"
        observed.append((op, record.get("status"), cursor))
    # The durable subscription starts at completed history. Reading the live
    # snapshot here previously skipped the unseen prefix of an in-flight turn.
    expected = expected_reads(scenario["id"])
    if observed != expected:
        return f"Unexpected recovery sequence: {observed} != {expected}"
    return None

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
        cursor = streams[-1][-1]
        high = max([cursor, *batch[-1]])
        for i, page in enumerate(batch):
            more = i + 1 < len(batch)
            pages.append((cursor, page, high, more))
            if more:
                cursor = page[-1]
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
        "parallel-follow-ups": [a, [b, c], history(a, b), history(c)],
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

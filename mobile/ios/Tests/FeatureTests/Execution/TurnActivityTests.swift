import Foundation
import ExecutionFeature
import TalosModels
import Testing

struct TurnActivityTests {
    private let reasoning = TranscriptItem.execution(TurnExecution(
        turnID: "t", state: .completed, steps: [], hasReasoning: true, id: "thinking"
    ))
    private let commentary = TranscriptItem.message(SessionMessage(
        id: "note", role: .assistant, text: "Checking", turnID: "t", isCommentary: true
    ))
    private let tool = TranscriptItem.execution(TurnExecution(
        turnID: "t", state: .completed, steps: [.init(id: "call", tool: "Read", state: .completed, durationMS: 875)]
    ))

    @Test func completionFoldsOnlyTheProcessAndKeepsItsAnchor() throws {
        let question = TranscriptItem.message(SessionMessage(id: "q", role: .user, text: "Check", turnID: "t"))
        let answer = TranscriptItem.message(SessionMessage(
            id: "a", role: .assistant, text: "Done", turnID: "t", isFinalAnswer: true
        ))
        let items = [question, reasoning, commentary, tool, answer]
        let live = SessionSnapshot(messages: [], activeTurnID: "t", waitingForInput: true)
        let active = TurnActivityRow.rows(items, snapshot: live)
        try #require(active.count == 3)
        guard case .activity(let current) = active[1] else { Issue.record("Missing live activity"); return }
        #expect(current.live)
        let settled = SessionSnapshot(messages: [], completedTurnIDs: ["t"],
                                      processTimings: ["t": .init(durationMS: 62_001)])
        let rows = TurnActivityRow.rows(items, snapshot: settled)
        try #require(rows.count == 3)
        #expect(rows.first == .item(question))
        #expect(rows.last == .item(answer))
        guard case .activity(let activity) = rows[1] else { Issue.record("Missing activity"); return }
        #expect(!activity.live)
        #expect(activity.id == current.id)
        #expect(activity.id == reasoning.id)
        #expect(activity.items == [reasoning, commentary, tool])
        #expect(activity.duration == "1m02s")
        #expect(activity.outcome == .worked)
    }

    @Test func steeringSplitsActivityWithoutDuplicatingTimeOrHidingFailures() throws {
        let steer = TranscriptItem.message(SessionMessage(id: "s", role: .user, text: "Again", turnID: "t"))
        let legacy = TranscriptItem.message(SessionMessage(id: "a", role: .assistant, text: "Earlier", turnID: "t"))
        let failure = TranscriptItem.message(SessionMessage(id: "f", role: .system, parts: [.turnFailed], turnID: "t"))
        let snapshot = SessionSnapshot(messages: [], completedTurnIDs: ["t"],
                                       processTimings: ["t": .init(durationMS: 2_300, outcome: .interrupted)])
        let rows = TurnActivityRow.rows([reasoning, steer, tool, legacy, failure], snapshot: snapshot)
        try #require(rows.count == 5)
        guard case .activity(let first) = rows[0], case .activity(let last) = rows[2] else {
            Issue.record("Expected two activity groups")
            return
        }
        #expect(first.duration == nil)
        #expect(rows[1] == .item(steer))
        #expect(last.duration == "2.3s")
        #expect(last.outcome == .interrupted)
        #expect(rows[3] == .item(legacy))
        #expect(rows[4] == .item(failure))
    }

    @Test func usesOnlyTurnTimingAndMatchesWebRounding() {
        for (ms, expected) in [(nil, nil), (0, nil), (500, "500ms"), (1_000, "1s"), (9_999, "10s"),
                               (10_501, "11s"), (59_500, "1m00s")] as [(UInt64?, String?)] {
            let snapshot = SessionSnapshot(messages: [], completedTurnIDs: ["t"],
                                           processTimings: ["t": .init(durationMS: ms)])
            let rows = TurnActivityRow.rows([tool], snapshot: snapshot)
            guard case .activity(let activity) = rows.first else { Issue.record("Missing tool group"); return }
            #expect(activity.duration == expected)
        }
    }

    @Test func earlyInterruptionHasAStatusWithoutAnEmptyDisclosure() throws {
        let failure = SessionMessage(id: "cancel", role: .system, parts: [.turnFailed], turnID: "t")
        let snapshot = SessionSnapshot(messages: [failure], completedTurnIDs: ["t"],
                                       processTimings: ["t": .init(outcome: .interrupted)])
        let rows = TurnActivityRow.rows([.message(failure)], snapshot: snapshot)
        guard case .activity(let header) = rows.first else { Issue.record("Missing interruption"); return }
        #expect(header.items.isEmpty && header.outcome == .interrupted && !header.id.isEmpty)
    }

    @Test func headersRespectServerTimingAndOutcome() {
        let now = Date(timeIntervalSince1970: 100)
        let locale = Locale(identifier: "zh-Hans")
        for (outcome, title) in [(TurnProcessTiming.Outcome.worked, "已执行"), (.interrupted, "已中断"),
                                 (.failed, "执行失败"), (.stopped, "已停止")] {
            for ms in [nil, UInt64(1_500)] {
                let timing = TurnProcessTiming(durationMS: ms, outcome: outcome)
                let snapshot = SessionSnapshot(messages: [], completedTurnIDs: ["t"], processTimings: ["t": timing])
                let rows = TurnActivityRow.rows([tool], snapshot: snapshot)
                guard case .activity(let activity) = rows.first else { Issue.record("Missing process"); return }
                let expected = ms == nil ? title : title + " · 1.5s"
                #expect(activity.title(paused: false, now: now, locale: locale) == expected)
            }
        }
    }

    @Test func pausedHeaderDoesNotCountDisconnectedTimeAndKeepsWaitingInputVisible() {
        let now = Date(timeIntervalSince1970: 100)
        let locale = Locale(identifier: "zh-Hans")
        let waiting = TranscriptItem.execution(TurnExecution(
            turnID: "t", state: .waiting, steps: [.init(id: "input", tool: "Ask", state: .waiting)]
        ))
        for timed in [true, false] {
            let timing = TurnProcessTiming(startedAt: timed ? now.addingTimeInterval(-15) : nil,
                                           durationMS: timed ? 4_000 : nil)
            let snapshot = SessionSnapshot(messages: [], activeTurnID: "t", processTimings: ["t": timing])
            let rows = TurnActivityRow.rows([reasoning, waiting], snapshot: snapshot)
            guard case .activity(let activity) = rows.first else { Issue.record("Missing process"); return }
            #expect(activity.waitingItems == [waiting])
            #expect(activity.title(paused: false, now: now, locale: locale) == (timed ? "执行中 · 15s" : "执行中"))
            #expect(activity.title(paused: true, now: now, locale: locale) == (timed ? "已用时 · 4s" : "已用时"))
        }
    }
}

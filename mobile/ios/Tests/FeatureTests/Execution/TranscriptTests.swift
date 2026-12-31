import TalosModels
import ExecutionFeature
import Testing

struct TranscriptTests {
    @Test func preservesToolOnlyTurnAndSummaryBeforeAnswer() {
        let question = SessionMessage(id: "one", role: .user, text: "Check", turnID: "first")
        let answer = SessionMessage(id: "two", role: .assistant, text: "Done", turnID: "first")
        let first = TurnExecution(turnID: "first", state: .completed, steps: [], summary: "Read file")
        let second = TurnExecution(turnID: "second", state: .running,
                                   steps: [.init(id: "check", tool: "shell", state: .running)])
        let snapshot = SessionSnapshot(messages: [question, answer], activeTurnID: "second",
                                       completedTurnIDs: ["first"], executions: [first, second])
        #expect(TranscriptItem.ordered(snapshot) == [
            .message(question), .execution(first), .message(answer), .execution(second)
        ])
    }

    @Test func reasoningWithoutToolCallsAppearsBeforeAnswer() {
        let reasoning = TurnExecution(turnID: "turn", state: .completed, steps: [], hasReasoning: true)
        let answer = SessionMessage(id: "answer", role: .assistant, text: "Done", turnID: "turn")
        let snapshot = SessionSnapshot(messages: [answer], completedTurnIDs: ["turn"], executions: [reasoning])
        #expect(TranscriptItem.ordered(snapshot) == [.execution(reasoning), .message(answer)])
    }

    @Test func childOrchestrationStaysOutOfTheTranscript() {
        let child = ["spawn_agent", "send_message", "wait_agent", "interrupt_agent", "followup_task", "list_agents"]
            .map { ExecutionStep(id: $0, tool: $0, state: .completed) }
        let read = ExecutionStep(id: "ordinary", tool: "Read", state: .completed)
        let activity = TurnExecution(turnID: "parent", state: .completed, steps: child, summary: "Child actions")
        let mixed = TurnExecution(turnID: "mixed", state: .running, steps: child + [read], hasReasoning: true)
        let snapshot = SessionSnapshot(messages: [], activeTurnID: "mixed", completedTurnIDs: ["parent"],
                                       executions: [activity, mixed])
        let expected = TurnExecution(turnID: "mixed", state: .running, steps: [read], hasReasoning: true)
        #expect(TranscriptItem.ordered(snapshot) == [.execution(expected)])
        #expect(snapshot.executions.first?.steps == child)
    }

    @Test func liveStepFollowsParallelWorkOnlyWhileRunning() {
        let steps: [ExecutionStep] = [
            .init(id: "first", tool: "Read", state: .running),
            .init(id: "second", tool: "Bash", state: .running),
            .init(id: "third", tool: "Grep", state: .completed)
        ]
        #expect(TurnExecution(turnID: "t", state: .running, steps: steps).liveStepID == "second")
        #expect(TurnExecution(turnID: "t", state: .waiting, steps: steps).liveStepID == nil)
        #expect(TurnExecution(turnID: "t", state: .completed, steps: steps).liveStepID == nil)
    }
}

extension TranscriptTests {
    @Test func alternatesTextAndActivityWithoutRepeatingTheAuthor() throws {
        let question = SessionMessage(id: "q", role: .user, text: "Check", turnID: "turn")
        let reply = SessionMessage(id: "r", role: .assistant,
                                   parts: [.text("Plan"), .text("Update"), .text("Answer")], turnID: "turn")
        let activity = TurnExecution(turnID: "turn", state: .running, steps: [
            .init(id: "a", tool: "Read", state: .completed),
            .init(id: "b", tool: "spawn_agent", state: .completed),
            .init(id: "c", tool: "Bash", state: .running)
        ], segments: [
            .init(afterPartCount: 2, stepRange: 0..<1, hasReasoning: true, publicReasoning: "Inspect"),
            .init(afterPartCount: 3, stepRange: 1..<2),
            .init(afterPartCount: 3, stepRange: 2..<2, notice: "Compacted"),
            .init(afterPartCount: 3, stepRange: 2..<3, summary: "Run")
        ])
        let snapshot = SessionSnapshot(messages: [question, reply], activeTurnID: "turn", executions: [activity])
        let items = TranscriptItem.ordered(snapshot)
        #expect(items.map { item in
            switch item {
            case .message(let message): message.text
            case .execution(let execution): execution.steps.map(\.tool).joined()
            }
        } == ["Check", "Plan", "Read", "Update", "Compacted", "Bash", "Answer"])
        #expect(Set(items.map(\.id)).count == items.count)
        #expect(items[1].startsReply(after: items[0]))
        #expect(TranscriptItem.replyStarts([items[4], items[1], items[2]]) == [items[1].id])
        for index in 2..<items.count {
            #expect(!items[index].startsReply(after: items[index - 1]))
        }
        guard case .execution(let first) = items[2], case .execution(let second) = items[5] else {
            Issue.record("Missing tool activity")
            return
        }
        #expect(first.publicReasoning == "Inspect" && second.summary == "Run")
        #expect(first.state == .completed && second.state == .running)
        let older = SessionMessage(id: "old", role: .assistant, text: "Earlier", turnID: "first")
        let paged = SessionSnapshot(messages: [older, question, reply], activeTurnID: "turn",
                                    completedTurnIDs: ["first"], executions: [activity])
        #expect(Array(TranscriptItem.ordered(paged).dropFirst()) == items)
    }
}

extension TranscriptTests {
    @Test func subagentReportsStayOutsideUserHistoryAndAnswerActions() {
        let report = SessionMessage(id: "report", role: .subagentReport, text: "Progress", turnID: "t")
        let answer = SessionMessage(id: "answer", role: .assistant, text: "Done", turnID: "t",
                                    isFinalAnswer: true, isLastFinalAnswer: true)
        let snapshot = SessionSnapshot(messages: [report, answer], completedTurnIDs: ["t"],
                                       processTimings: ["t": .init(outcome: .worked)])
        let items = TranscriptItem.ordered(snapshot)
        #expect(items == [.message(report), .message(answer)])
        #expect(TranscriptItem.replyStarts(items) == ["message:answer"])
        #expect(snapshot.messages.filter { $0.role == .user }.isEmpty)
        #expect(!report.showsAnswerActions(in: snapshot))
        #expect(answer.showsAnswerActions(in: snapshot))
    }

    @Test func actionsRequireLastAnswerAndSuccessfulTurn() {
        func answer(_ text: String, last: Bool = true) -> SessionMessage {
            SessionMessage(id: "a", role: .assistant, text: text, turnID: "t",
                           isFinalAnswer: true, isLastFinalAnswer: last)
        }
        let partial = answer("Text streamed before interruption")
        for outcome in [TurnProcessTiming.Outcome.failed, .stopped, .interrupted, .worked] {
            let snapshot = SessionSnapshot(messages: [partial], completedTurnIDs: ["t"],
                                           processTimings: ["t": .init(outcome: outcome)])
            #expect(partial.showsAnswerActions(in: snapshot) == (outcome == .worked))
            #expect(!answer("  \n").showsAnswerActions(in: snapshot))
            #expect(!answer("Earlier", last: false).showsAnswerActions(in: snapshot))
        }
        let streaming = SessionSnapshot(messages: [partial], activeTurnID: "t", processTimings: ["t": .init()])
        #expect(!partial.showsAnswerActions(in: streaming))
    }

    @Test func metricsHideMissingDataAndUseWebPrecision() {
        #expect(ReplyMetric.items(.init()).isEmpty)
        #expect(ReplyMetric.items(.init(outputTokens: 1, totalTokens: 1200, modelRounds: 1,
                                        durationMS: 3000)) == [.speed("0.33"), .total("1.2k"), .rounds(1), .calls(0), .errors(0)])
        #expect(ReplyMetric.items(.init(totalTokens: 2_000_000, toolCalls: 3, toolErrors: 1,
                                        durationMS: 0)) == [.total("2.0m"), .calls(3), .errors(1)])
    }

    @Test func finalSliceAloneOwnsReplyMetadata() throws {
        let answer = SessionMessage(id: "a", role: .assistant, parts: [.text("Checking"), .text("**Done**")],
                                    turnID: "turn", isFinalAnswer: true, isLastFinalAnswer: true,
                                    completedAt: .now, metrics: .init(totalTokens: 32))
        let activity = TurnExecution(turnID: "turn", state: .completed, steps: [], segments: [
            .init(afterPartCount: 1, stepRange: 0..<0, hasReasoning: true)
        ])
        let snapshot = SessionSnapshot(messages: [answer], completedTurnIDs: ["turn"], executions: [activity])
        let answers = TranscriptItem.ordered(snapshot).compactMap { item -> SessionMessage? in
            if case .message(let message) = item, message.isFinalAnswer { return message }
            return nil
        }
        #expect(answers.count == 1)
        let tail = try #require(answers.first)
        #expect(tail.isLastFinalAnswer && tail.text == "**Done**")
        #expect(tail.metrics == answer.metrics && tail.completedAt == answer.completedAt)
    }
}

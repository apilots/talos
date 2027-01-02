import TalosModels
import Foundation
@testable import TalosSDK
import Testing

struct SessionExecutionTests {
    @Test func reasoningWithoutToolsPreservesActivityButNoPrivateContent() throws {
        let raw = #"""
        {"messageId":"m","turnId":"t","role":"agent","blocks":[
          {"blockId":"b","status":"running","content":{"type":"reasoning","data":{"text":"Compare files","raw":"not-for-display"}}}]}
        """#
        let message: WireMessage = try GatewayClient.decode(Data(raw.utf8))
        #expect(message.blocks.first?.content.text == nil)
        for state in [TurnExecution.State.running, .completed, .waiting] {
            let item = try #require(TurnExecution.project(turnID: "t", messages: [message], state: state))
            #expect(item.hasReasoning)
            #expect(item.publicReasoning == "Compare files")
            #expect(item.isThinking == (state == .running))
            #expect(item.steps.isEmpty && item.summary == nil)
        }
    }

    @Test func fractionalExecutionTimesDoNotDropTheTranscript() throws {
        for (wire, expected) in [("8.712", UInt64(9)), ("0.125", 0), ("-1", nil), ("1e30", nil)] {
            let json = #"""
            {"callId":"read","toolName":"Read","isError":false,"metrics":{"executionDurationMs":\#(wire)},
             "content":[{"type":"file_read","path":"hello.txt","content":"hello","offset":10,"truncated":false}]}
            """#
            let result: WireToolResult = try GatewayClient.decode(Data(json.utf8))
            #expect(result.output == "hello.txt\nhello")
            #expect(result.durationMS == expected)
            #expect(result.fileOffset == 10)
        }
    }

    private func projection() throws -> SessionProjection {
        let history = #"""
        {"data":[{"identity":{"sessionId":"s","turnId":"a"},"completedAt":42,"completedEventSeq":2,
         "result":{"status":"completed","result":{"messages":[
           {"messageId":"q","turnId":"a","role":"user","blocks":[
             {"blockId":"0","content":{"type":"userContent","data":{"type":"text","text":"Check"}}}]},
           {"messageId":"m","turnId":"a","role":"agent","blocks":[
             {"blockId":"1","content":{"type":"toolCall","data":{"callId":"c","name":"Bash","arguments":{"state":"complete","value":{"command":"git status"}}}}},
             {"blockId":"2","content":{"type":"toolCall","data":{"callId":"d","name":"Edit","arguments":{"state":"complete","value":{"file_path":"App.swift"}}}}}]},
           {"messageId":"n","turnId":"a","role":"tool","blocks":[
             {"blockId":"3","content":{"type":"toolResult","data":{"callId":"d","toolName":"Edit","isError":false,"content":[
               {"type":"diff","files":[{"path":"App.swift","hunks":[{"lines":[{"kind":"removed","text":"old"},{"kind":"added","text":"new"}]}],"truncated":false}]}]}}},
             {"blockId":"4","content":{"type":"toolResult","data":{"callId":"c","toolName":"Bash","isError":false,"metrics":{"executionDurationMs":30},"content":[
               {"type":"bash_output","stdout":"clean","stderr":"hidden","exit_code":0,"status":"completed"}]}}}]}
         ]}}}]}
        """#
        let active = #"""
        {"lastCompletedEventSeq":2,"activeTurn":{"identity":{"sessionId":"s","turnId":"b"},
         "state":"running","lastEventSeq":5,"lastEventId":"5","messages":[
           {"messageId":"m","turnId":"b","role":"agent","blocks":[
             {"blockId":"0","content":{"type":"reasoning","data":{"text":"hidden"}}},
             {"blockId":"1","content":{"type":"toolCall","data":{"name":"Bash","callId":"c","arguments":{"state":"streaming","jsonFragment":"hidden"}}}}]}
         ]}}
        """#
        return try #require(try SessionProjection(sessionID: "s", history: GatewayClient.decode(Data(history.utf8)),
                                                   current: GatewayClient.decode(Data(active.utf8))))
    }

    @Test func executionIsScopedAndOrderedByInvocation() throws {
        let snapshot = try projection().snapshot
        #expect(snapshot.primaryCompletion == nil)
        #expect(snapshot.messages.map(\.text) == ["Check"])
        #expect(snapshot.messages.first?.turnID == "a")
        #expect(snapshot.executions.map(\.turnID) == ["a", "b"])
        #expect(snapshot.executions.first?.steps == [
            ExecutionStep(id: "c", tool: "Bash", state: .completed, input: "git status", output: "clean", durationMS: 30, exitCode: 0),
            ExecutionStep(id: "d", tool: "Edit", state: .completed, input: "App.swift", output: "App.swift\n- old\n+ new")
        ])
        #expect(snapshot.executions.last?.steps == [ExecutionStep(id: "c", tool: "Bash", state: .running)])
    }

    private func event(_ seq: Int, _ payload: String) throws -> TimelineRecord {
        let json = #"""
        {"eventId":"e\#(seq)","eventSeq":\#(seq),"event":{"type":"agent","data":{
          "identity":{"sessionId":"s","turnId":"b"},"payload":\#(payload)}}}
        """#
        return try GatewayClient.decode(Data(json.utf8))
    }

    @Test func compactionDeltaPreservesIdentityAndReportsStage() throws {
        var state = try projection()
        let start = #"""
        {"type":"messageBlockStarted","data":{"messageId":"m","block":{"blockId":"2","status":"running",
         "content":{"type":"contextCompaction","data":{"trigger":"user_requested","stage":"preparing"}}}}}
        """#
        let delta = #"""
        {"type":"messageBlockDelta","data":{"messageId":"m","blockId":"2","delta":{"type":"contextCompaction",
         "data":{"stage":"summarizing","message":"Summarizing"}}}}
        """#
        #expect(try state.apply(event(6, start)) == .publish)
        #expect(try state.snapshot.compaction?.stage == "preparing")
        #expect(try state.apply(event(7, delta)) == .publish)
        #expect(try state.snapshot.compaction == SessionCompaction(
            turnID: "b", messageID: "m", blockID: "2", stage: "summarizing", trigger: "user_requested", status: "running"
        ))
        #expect(try state.snapshot.executions.last?.segments.last?.notice == "Summarizing")
        let missing = delta.replacingOccurrences(of: #""blockId":"2""#, with: #""blockId":"3""#)
        #expect(try state.apply(event(8, missing)) == .refresh)
    }

    @Test func progressAndResultReplaceTheSameStep() throws {
        var state = try projection()
        let progress = #"""
        {"type":"messageBlockDelta","data":{"messageId":"m","blockId":"1",
         "delta":{"type":"toolProgress","data":{"kind":"status","text":"Checking"}}}}
        """#
        let call = #"""
        {"type":"messageBlockCompleted","data":{"messageId":"m","block":{"blockId":"1",
         "content":{"type":"toolCall","data":{"callId":"c","name":"Bash","arguments":{
         "state":"complete","value":{"command":"curl -H 'Authorization: Bearer fixture'"}}}}}}}
        """#
        let result = #"""
        {"type":"messageCompleted","data":{"messageId":"r","turnId":"b","role":"tool","blocks":[
          {"blockId":"2","content":{"type":"toolResult","data":{"callId":"c","toolName":"Bash",
          "isError":true,"content":[{"type":"text","text":"raw failure"}]}}}]}}
        """#
        #expect(try state.apply(event(6, progress)) == .publish)
        #expect(try state.snapshot.executions.last?.steps.first?.output == "Checking")
        #expect(try state.apply(event(7, call)) == .publish)
        #expect(try state.apply(event(8, result)) == .publish)
        #expect(try state.snapshot.executions.last?.steps == [ExecutionStep(id: "c", tool: "Bash", state: .failed)])
    }
}

extension SessionExecutionTests {
    @Test func pendingActionOnlyWhileWaitingAndNotCancelling() throws {
        func snapshot(_ status: String, cancelling: Bool = false) throws -> SessionSnapshot {
            let json = #"""
            {"lastCompletedEventSeq":0,"activeTurn":{"identity":{"sessionId":"s","turnId":"b"},
             "state":"\#(status)","lastEventSeq":1,"lastEventId":"1","cancellationRequested":\#(cancelling),
             "messages":[],"pendingInput":{"type":"userAction","action":{"actionId":"ask","callId":"c",
             "state":"pending","params":{"type":"question","params":{"header":"Header","question":"Choose",
             "options":[{"id":"1","label":"One","description":"First"}]}}}}}}
            """#
            let page = HistoryPage(historyGeneration: nil, data: [], lastStableEventId: nil)
            let active: ActiveResponse = try GatewayClient.decode(Data(json.utf8))
            let state = try #require(try SessionProjection(sessionID: "s", history: page, current: active))
            return try state.snapshot
        }
        #expect(try snapshot("waitingForInput").pendingAction?.actionID == "ask")
        let cancelled = try snapshot("waitingForInput", cancelling: true)
        #expect(cancelled.pendingAction == nil && cancelled.cancellationRequested)
        #expect(try snapshot("running").pendingAction == nil)
    }

    @Test func summaryIsSeparateAndSensitiveOutputIsOmitted() throws {
        let json = #"""
        {"messageId":"m","turnId":"a","role":"agent","blocks":[
          {"blockId":"1","content":{"type":"executionSummary","data":{"text":"Checked files"}}},
          {"blockId":"1b","content":{"type":"executionSummary","data":{"text":"API_KEY=fixture"}}},
          {"blockId":"1c","content":{"type":"executionSummary","data":{"text":"Found matches"}}},
          {"blockId":"2","content":{"type":"toolResult","data":{"callId":"d","toolName":"Read",
           "isError":false,"content":[{"type":"file_read","path":".env","content":"API_KEY=fixture"}]}}}
        ]}
        """#
        let message: WireMessage = try GatewayClient.decode(Data(json.utf8))
        #expect(try message.visible(turn: "a") == nil)
        let execution = try #require(TurnExecution.project(turnID: "a", messages: [message], state: .completed))
        #expect(execution.summary == "Checked files\n\nFound matches")
        #expect(execution.steps == [ExecutionStep(id: "d", tool: "Read", state: .completed)])
    }
}

extension SessionExecutionTests {
    @Test func activityTargetsAreScopedToTheTool() throws {
        let arguments = #"""
        {"command":"ls","path":"a.txt","pattern":"*.txt","query":"Read","url":"https://example.com","other":"ignored"}
        """#
        for (tool, target) in [("Bash", "ls"), ("Read", "a.txt"), ("Write", "a.txt"), ("Edit", "a.txt"),
                               ("Glob", "*.txt"), ("Grep", "*.txt"), ("WebFetch", "https://example.com"),
                               ("ToolSearch", "Read"), ("Other", nil)] {
            let raw = #"""
            {"callId":"c","name":"\#(tool)","arguments":{"state":"complete","value":\#(arguments)}}
            """#
            let call: WireToolCall = try GatewayClient.decode(Data(raw.utf8))
            #expect(call.input == target)
        }
    }

    @Test func progressCombinesStdoutAndRejectsSplitCredentials() throws {
        let raw = #"""
        {"callId":"c","name":"Bash","progress":[{"kind":"stdout","text":"first\n"},{"kind":"stderr","text":"hidden"}]}
        """#
        var call: WireToolCall = try GatewayClient.decode(Data(raw.utf8))
        call.observe(.init(kind: "stdout", text: "second"))
        call.observe(.init(kind: "status", text: "Checking"))
        #expect(call.progress == "first\nsecond")
        for chunk in ["\nAPI_", "KEY=", "fixture"] {
            call.observe(.init(kind: "stdout", text: chunk))
        }
        #expect(call.progress == nil)
    }

    @Test func onlyEmptySuccessfulCommandsFallBackToStreamedStdout() throws {
        for (status, stdout, expected) in [("completed", "", "ab"), ("failed", "", nil),
                                           ("completed", "token=fixture", nil), ("completed", "done", "done")] {
            let raw = #"""
            {"messageId":"m","turnId":"a","role":"agent","blocks":[
              {"blockId":"1","content":{"type":"toolCall","data":{"name":"Bash","callId":"c",
               "progress":[{"kind":"stdout","text":"a"},{"kind":"stdout","text":"b"}]}}},
              {"blockId":"2","content":{"type":"toolResult","data":{"callId":"c","toolName":"Bash","isError":false,
               "content":[{"type":"bash_output","status":"\#(status)","stdout":"\#(stdout)"}]}}}
            ]}
            """#
            let message: WireMessage = try GatewayClient.decode(Data(raw.utf8))
            let execution = try #require(TurnExecution.project(turnID: "a", messages: [message], state: .completed))
            #expect(execution.steps.first?.output == expected)
        }
    }

    @Test func typedResultsOnlyExposePublicFields() throws {
        func result(_ name: String, _ item: String, error: Bool = false) throws -> WireToolResult {
            let raw = #"""
            {"callId":"c","toolName":"\#(name)","isError":\#(error),"content":[\#(item)]}
            """#
            return try GatewayClient.decode(Data(raw.utf8))
        }
        let catalog = #"""
        {"type":"json","value":{"matches":[{"public_name":"Read","description":"Open files","unavailable_reason":"hidden"},
         {"public_name":"Write","description":"Save files"}],"extra":"hidden"}}
        """#
        #expect(try result("ToolSearch", catalog).output == "Read · Open files\nWrite · Save files")
        #expect(try result("ToolSearch", catalog, error: true).output == nil)
        #expect(try result("Other", catalog).output == nil)
        #expect(try result("ToolSearch", #"{"type":"json","value":"hidden"}"#).output == nil)
        let matches = #"""
        {"type":"search_results","matches":[{"path":"foo","line":4,"text":"found","before":["a","b","c"],"after":["d","e","f"]},
          {"path":"bar","line":8,"text":"also"}],"more_available":true}
        """#
        #expect(try result("Grep", matches).output == "  b\n  c\nfoo:4 found\n  d\n  e\nbar:8 also\n…")
        let web = #"""
        {"type":"web_reference","title":"About","source_domain":"example.org","url":"https://example.org","snippet":"Info"}
        """#
        #expect(try result("WebSearch", web).output == "About\nexample.org\nhttps://example.org\nInfo")
        #expect(try result("WebFetch", web.replacingOccurrences(of: "Info", with: "password=fixture")).output == nil)
        let failed = try result("Bash", #"{"type":"bash_output","exit_code":1,"stdout":"raw failure"}"#, error: true)
        #expect(failed.exitCode == 1 && failed.output == nil)
    }
}

extension SessionExecutionTests {
    @Test func liveAndHistoricalBlocksKeepTheSamePositionsWhenResultsArriveLate() throws {
        let raw = #"""
        {"messageId":"m","turnId":"b","role":"agent","blocks":[
          {"blockId":"0","content":{"type":"assistantText","data":{"text":"Plan"}}},
          {"blockId":"1","status":"running","content":{"type":"reasoning","data":{"text":"Look","raw":"hidden"}}},
          {"blockId":"2","content":{"type":"toolCall","data":{"callId":"c","name":"Read"}}},
          {"blockId":"3","content":{"type":"assistantText","data":{"text":"Update"}}},
          {"blockId":"4","content":{"type":"executionSummary","data":{"text":"Run tests"}}},
          {"blockId":"5","content":{"type":"toolCall","data":{"callId":"d","name":"Bash"}}},
          {"blockId":"6","status":"completed","content":{"type":"contextCompaction",
           "data":{"message":"Compacted","trigger":"user_requested","stage":"completed","outcome":"applied"}}},
          {"blockId":"7","content":{"type":"systemNotice","data":{"content":{"type":"text","data":"Ready"}}}},
          {"blockId":"8","content":{"type":"assistantText","data":{"text":"Done"}}}
        ]}
        """#
        let result = #"""
        {"messageId":"r","turnId":"b","role":"tool","blocks":[
          {"blockId":"a","content":{"type":"toolResult","data":{"callId":"c","toolName":"Read",
           "isError":false,"content":[{"type":"text","text":"file"}]}}},
          {"blockId":"b","content":{"type":"reasoning","data":{"text":"hidden"}}}
        ]}
        """#
        var state = try projection()
        let snapshot = #"{"type":"messageSnapshot","data":\#(raw)}"#
        #expect(try state.apply(event(6, snapshot)) == .publish)
        func delta(_ text: String) -> String {
            #"""
            {"type":"messageBlockDelta","data":{"messageId":"m","blockId":"1","delta":{"type":"text","data":"\#(text)"}}}
            """#
        }
        #expect(try state.apply(event(7, delta(" closer"))) == .publish)
        let before = try #require(try state.snapshot.executions.last)
        #expect(try state.apply(event(8, #"{"type":"messageCompleted","data":\#(result)}"#)) == .publish)
        let live = try #require(try state.snapshot.executions.last)
        #expect(live.segments == before.segments)
        #expect(live.publicReasoning == "Look closer" && live.summary == "Run tests")
        #expect(live.steps.map(\.id) == ["c", "d"] && live.steps.first?.output == "file")
        #expect(live.segments.map(\.afterPartCount) == [1, 2, 2, 2])
        #expect(live.segments.map(\.stepRange) == [0..<1, 1..<2, 2..<2, 2..<2])
        #expect(live.segments.compactMap(\.notice) == ["Compacted", "Ready"])
        #expect(try state.snapshot.messages.last?.text == "Plan\nUpdate\nDone")
        #expect(try state.snapshot.messages.last?.isCommentary == false)
        let history = #"""
        {"data":[{"identity":{"sessionId":"s","turnId":"b"},"completedEventSeq":9,
         "result":{"status":"completed","result":{"messages":[\#(raw),\#(result)]}}}]}
        """#
        let inactive = ActiveResponse(historyGeneration: nil, activeTurn: nil, lastCompletedEventSeq: 9)
        let completed = try #require(try SessionProjection(sessionID: "s", history: GatewayClient.decode(Data(history.utf8)),
                                                         current: inactive))
        #expect(try completed.snapshot.compaction?.outcome == "applied")
        #expect(try completed.snapshot.compaction == state.snapshot.compaction)
        let recorded = try #require(try completed.snapshot.executions.first)
        #expect(recorded.segments.map(\.afterPartCount) == live.segments.map(\.afterPartCount))
        #expect(recorded.publicReasoning == "Look" && !recorded.isThinking)
        #expect(try state.apply(event(9, delta(" password=fixture"))) == .publish)
        #expect(try state.snapshot.executions.last?.publicReasoning == nil)
    }
}

extension SessionExecutionTests {
    @Test func onlyExplicitFinalAnswersOwnActionsAndTheLastOneOwnsTurnMetrics() throws {
        let metrics = #"""
        {"modelRounds":2,"toolCalls":3,"toolSuccesses":2,"toolErrors":1,"durationMs":2500,
         "usage":{"input_tokens":150,"output_tokens":25,"total_tokens":175}}
        """#
        let message = #"""
        {"messageId":"m","turnId":"b","role":"agent","blocks":[
          {"blockId":"0","startedAt":5,"completedAt":10,"content":{"type":"assistantText","data":{"phase":"commentary","text":"Plan"}}},
          {"blockId":"1","completedAt":12,"content":{"type":"assistantText","data":{"phase":"finalAnswer","text":"First"}}},
          {"blockId":"2","content":{"type":"toolCall","data":{"callId":"c","name":"Read"}}},
          {"blockId":"3","content":{"type":"assistantText","data":{"phase":"pending","text":"Check"}}},
          {"blockId":"4","completedAt":17,"content":{"type":"assistantText","data":{"phase":"finalAnswer","text":"Last"}}}
        ]}
        """#
        let history = #"""
        {"data":[{"identity":{"sessionId":"s","turnId":"b"},"completedEventSeq":9,"completedAt":20,
         "result":{"status":"completed","result":{"messages":[\#(message)],"metrics":\#(metrics)}}},
         {"identity":{"sessionId":"s","turnId":"c"},"completedEventSeq":10,
         "result":{"status":"failed","result":{"messages":[],"failure":{"error":{"code":"cancelled"}}}}}]}
        """#
        let inactive = ActiveResponse(historyGeneration: nil, activeTurn: nil, lastCompletedEventSeq: 10)
        let state = try #require(try SessionProjection(sessionID: "s", history: GatewayClient.decode(Data(history.utf8)),
                                                     current: inactive))
        let snapshot = try state.snapshot
        #expect(snapshot.completedTurnIDs == ["b", "c"])
        #expect(snapshot.processTimings["b"] == TurnProcessTiming(startedAt: Date(timeIntervalSince1970: 5), durationMS: 2500))
        #expect(snapshot.processTimings["c"]?.outcome == .interrupted)
        let wire: WireMessage = try GatewayClient.decode(Data(message.utf8))
        let limited = TurnProcessTiming.project([wire], metrics: nil, status: "completed", stopReason: .outputLimit)
        #expect(!limited.endedNormally)
        let fallback = TurnProcessTiming.project([wire], metrics: nil, status: "failed")
        #expect(fallback.durationMS == 5000 && fallback.outcome == .failed)
        #expect(TurnProcessTiming.project([wire], metrics: nil, status: "cancelled").outcome == .stopped)
        #expect(snapshot.executions.first?.segments.first?.afterPartCount == 2)
        let messages = snapshot.messages
        #expect(Set(messages.map(\.id)).count == 5)
        #expect(messages.map(\.isCommentary) == [true, false, true, false, false])
        #expect(messages.map(\.isFinalAnswer) == [false, true, false, true, false])
        #expect(messages.map(\.isLastFinalAnswer) == [false, false, false, true, false])
        #expect(messages.compactMap(\.completedAt).map(\.timeIntervalSince1970) == [12, 17])
        #expect(messages.compactMap(\.metrics) == [TurnMetrics(inputTokens: 150, outputTokens: 25, totalTokens: 175,
                                                              modelRounds: 2, toolCalls: 3, toolErrors: 1, durationMS: 2500)])
        let answer = try #require(messages.filter(\.isLastFinalAnswer).first)
        #expect(answer.text == "Last" && answer.metrics?.tokensPerSecond == 10)
        #expect(answer.slice(0..<1, id: answer.id) == answer)
        #expect(try JSONDecoder().decode(SessionMessage.self, from: JSONEncoder().encode(answer)) == answer)

        let active = #"""
        {"lastCompletedEventSeq":0,"activeTurn":{"identity":{"sessionId":"s","turnId":"b"},
          "state":"running","lastEventSeq":5,"lastEventId":"5","metrics":\#(metrics),"messages":[\#(message)]}}
        """#
        let empty = HistoryPage(historyGeneration: nil, data: [], lastStableEventId: nil)
        var live = try #require(try SessionProjection(sessionID: "s", history: empty, current: GatewayClient.decode(Data(active.utf8))))
        #expect(try live.snapshot.messages == Array(messages.dropLast()))
        #expect(try live.snapshot.completedTurnIDs.isEmpty)
        let updated = metrics.replacingOccurrences(of: "2500", with: "0")
        #expect(try live.apply(event(6, #"{"type":"metricsUpdated","data":\#(updated)}"#)) == .publish)
        let refreshed = try #require(try live.snapshot.messages.last)
        #expect(refreshed.id == answer.id && refreshed.metrics?.durationMS == 0)
        #expect(refreshed.metrics?.tokensPerSecond == nil)
        #expect(try live.snapshot.processTimings["b"]?.durationMS == nil)

        let stopped = #"""
        [{"messageId":"partial","turnId":"b","role":"agent","blocks":[
          {"blockId":"p","status":"cancelled","content":{"type":"assistantText","data":{"phase":"pending","text":"Partial"}}}
        ]}]
        """#
        let fragment = try #require(try WireMessage.project(GatewayClient.decode(Data(stopped.utf8)), turn: "b", metrics: nil).first)
        #expect(fragment.text == "Partial" && !fragment.isCommentary && !fragment.isFinalAnswer)
        let pending = #"""
        {"type":"messageBlockStarted","data":{"messageId":"m","block":{"blockId":"5","status":"running",
         "content":{"type":"assistantText","data":{"phase":"pending","text":"New"}}}}}
        """#
        #expect(try live.apply(event(7, pending)) == .publish)
        let draft = try #require(try live.snapshot.messages.last)
        #expect(draft.isCommentary && !draft.isFinalAnswer && draft.completedAt == nil)
        let final = #"""
        {"type":"messageBlockCompleted","data":{"messageId":"m","block":{"blockId":"5","status":"completed",
         "completedAt":22,"content":{"type":"assistantText","data":{"phase":"finalAnswer","text":"New answer"}}}}}
        """#
        #expect(try live.apply(event(8, final)) == .publish)
        let answers = try live.snapshot.messages.filter(\.isFinalAnswer)
        #expect(answers.map(\.isLastFinalAnswer) == [false, false, true])
        #expect(answers.last?.id == draft.id && answers.last?.completedAt?.timeIntervalSince1970 == 22)
        #expect(answers.compactMap(\.metrics).count == 1)
    }
}

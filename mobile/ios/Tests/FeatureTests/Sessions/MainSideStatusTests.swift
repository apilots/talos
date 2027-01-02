import Foundation
import TalosModels
import Testing
@testable import SessionsFeature

struct MainSideStatusTests {
    @Test func requestsAndFreshOutcomes() {
        let question = PendingAction(sessionID: "s", turnID: "t", actionID: "q", callID: "c",
                                     request: .question(header: "", prompt: "", options: []))
        let approval = PendingAction(sessionID: "s", turnID: "t", actionID: "a", callID: "c",
                                     request: .permission(title: "", description: nil, subject: nil, options: []))
        func cursor(active: String? = nil, completed: String? = nil, waiting: Bool = false,
                    action: PendingAction? = nil, outcome: TurnProcessTiming.Outcome? = nil,
                    failure: TurnFailureReason? = nil, generation: UInt64 = 1) -> MainStatusCursor {
            MainStatusCursor(.init(messages: [], activeTurnID: active, waitingForInput: waiting,
                completedTurnIDs: completed.map { [$0] } ?? [], pendingAction: action, historyGeneration: generation,
                processTimings: outcome.flatMap { result in completed.map { [$0: .init(outcome: result)] } } ?? [:],
                turnFailures: failure.flatMap { result in completed.map { [$0: result] } } ?? [:]))
        }
        var tracker = MainSideStatusTracker()
        tracker.update(cursor(completed: "old", outcome: .worked))
        #expect(tracker.status == nil)
        tracker.update(cursor(active: "t", completed: "old", waiting: true, action: question, outcome: .worked))
        #expect(tracker.status == .waiting)
        tracker.update(cursor(active: "t", completed: "old", action: approval, outcome: .worked))
        #expect(tracker.status == .approval)
        tracker.update(cursor(active: "t", completed: "old", outcome: .worked))
        #expect(tracker.status == nil)
        tracker.update(cursor(completed: "t", outcome: .worked))
        #expect(tracker.status == .completed)
        tracker.handled()
        tracker.update(cursor(completed: "t", outcome: .worked))
        #expect(tracker.status == nil)
        tracker.update(cursor(active: "next", completed: "t", outcome: .worked))
        tracker.update(cursor(completed: "next", outcome: .failed, failure: .timeout))
        #expect(tracker.status == .failed)
        tracker.update(cursor(active: "third", completed: "next", outcome: .failed, failure: .timeout))
        #expect(tracker.status == nil)
        tracker.update(cursor(completed: "third", outcome: .stopped))
        #expect(tracker.status == .stopped)
        tracker.update(cursor(completed: "history", outcome: .worked, generation: 2))
        #expect(tracker.status == nil)
        tracker.update(cursor())
        #expect(tracker.status == nil)
    }
}

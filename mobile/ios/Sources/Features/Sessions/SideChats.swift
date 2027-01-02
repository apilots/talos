import Foundation
import Observation
import TalosModels

struct SideRoot: Equatable {
    let id: String
    let generation: UInt64?
}

@MainActor
final class SideDestination: Identifiable {
    let id = UUID()
    let store: ConversationStore
    private(set) var submit: Bool

    init(store: ConversationStore, submit: Bool) {
        self.store = store
        self.submit = submit
    }

    func submitInitialQuestion() async {
        guard submit, !Task.isCancelled else { return }
        submit = false
        await store.send()
    }
}

extension SessionSnapshot {
    var sideAnswer: String? {
        guard activeTurnID == nil, let turn = completedTurnIDs.last,
              turnFailures[turn] == nil, processTimings[turn]?.outcome ?? .worked == .worked else { return nil }
        let text = messages.filter { $0.turnID == turn && $0.role == .assistant && $0.isFinalAnswer }
            .map(\.text).joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? nil : text
    }
}

/// Only metadata from the existing parent stream participates in the indicator.
struct MainStatusCursor: Equatable {
    let generation: UInt64?
    let active: String?
    let completed: String?
    let waiting: Bool
    let approval: PendingAction?
    let outcome: TurnProcessTiming.Outcome?
    let failure: TurnFailureReason?

    init(_ snapshot: SessionSnapshot) {
        generation = snapshot.historyGeneration
        active = snapshot.activeTurnID
        completed = snapshot.completedTurnIDs.last
        waiting = snapshot.waitingForInput
        approval = snapshot.pendingAction
        outcome = completed.flatMap { id in
            guard let timing = snapshot.processTimings[id], timing.endedNormally else { return nil }
            return timing.outcome
        }
        failure = completed.flatMap { snapshot.turnFailures[$0] }
    }
}

enum MainSideStatus: Equatable {
    case waiting, approval, completed, failed, stopped
}

struct MainSideStatusTracker {
    private(set) var status: MainSideStatus?
    private var previous: MainStatusCursor?

    private func requestStatus(_ cursor: MainStatusCursor) -> MainSideStatus? {
        if let action = cursor.approval {
            if case .question = action.request { return .waiting }
            return .approval
        }
        return cursor.waiting ? .waiting : nil
    }

    mutating func update(_ cursor: MainStatusCursor) {
        defer { previous = cursor }
        guard let previous, previous.generation == cursor.generation else {
            status = requestStatus(cursor)
            return
        }
        if let request = requestStatus(cursor) { status = request; return }
        if cursor.active != nil { status = nil; return }
        if let completed = cursor.completed, completed != previous.completed {
            if cursor.failure == .cancelled || cursor.outcome == .stopped || cursor.outcome == .interrupted {
                status = .stopped
            } else if cursor.failure != nil || cursor.outcome == .failed {
                status = .failed
            } else if cursor.outcome == .worked {
                status = .completed
            } else { status = nil }
        } else if status == .waiting || status == .approval { status = nil }
    }

    mutating func handled() { status = nil }
}

@MainActor @Observable
final class SideChats {
    private(set) var mainStatus = MainSideStatusTracker()
    private var positions: [String: String] = [:]
    private var newPosition: String?
    private(set) var rows: [SideChat] = []
    private(set) var available = false
    private(set) var unread = Set<String>()
    private var seen: [String: String] = [:]
    private var checksLeft: [String: Int] = [:]
    private var root: SideRoot?
    private var initialCompletion: [String: Int64]?
    var destination: SideDestination? {
        didSet {
            guard destination == nil, let side = oldValue?.store, side.root == root else { return }
            if let id = side.sessionID { positions[id] = side.sideReadingPosition }
            else { newPosition = side.sideReadingPosition }
            mainStatus.handled()
        }
    }
    var revision = 0

    func beginMain(_ snapshot: SessionSnapshot?) {
        mainStatus = MainSideStatusTracker()
        if let snapshot { mainStatus.update(MainStatusCursor(snapshot)) }
    }

    func observeMain(_ cursor: MainStatusCursor) {
        guard destination != nil else { return }
        mainStatus.update(cursor)
    }

    func returnToMain() {
        guard let destination else { return }
        destination.store.flush()
        self.destination = nil
    }

    func takePosition(_ id: String?) -> String? {
        if let id { return positions.removeValue(forKey: id) }
        defer { newPosition = nil }
        return newPosition
    }

    func admitted(_ id: String) {
        checksLeft[id] = 3
        revision += 1
    }

    func markSeen(_ id: String, snapshot: SessionSnapshot) {
        if let turn = snapshot.completedTurnIDs.last {
            seen[id] = turn
            unread.remove(id)
        }
    }

    func watch(_ parent: ConversationStore) async {
        guard let owner = parent.sideRoot, let service = parent.scope.service as? any SideChatServing else { return }
        repeat {
            await refresh(owner, parent: parent, service: service)
            let busy = destination != nil || !checksLeft.isEmpty || rows.contains { $0.status.active }
            do { try await Task.sleep(for: .seconds(busy ? 2 : 10)) } catch { return }
        } while !Task.isCancelled && parent.sideRoot == owner
    }

    func reset(for owner: SideRoot?) {
        guard root != owner else { return }
        root = owner
        mainStatus = MainSideStatusTracker()
        positions = [:]
        newPosition = nil
        destination = nil
        initialCompletion = nil
        available = false
        rows = []
        seen = [:]
        unread = []
        checksLeft = [:]
    }

    func refresh(_ owner: SideRoot, parent: ConversationStore, service: any SideChatServing) async {
        reset(for: owner)
        func valid() -> Bool { !Task.isCancelled && parent.sideRoot == owner && root == owner }
        do {
            let page = try await service.sideChats(rootID: owner.id)
            guard valid() else { return }
            available = true
            let previous = Dictionary(rows.map { ($0.id, $0) }, uniquingKeysWith: { row, _ in row })
            var ids = Set<String>()
            let values = page.filter { ids.insert($0.id).inserted }
            rows = values
            unread.formIntersection(ids)
            checksLeft = checksLeft.filter { ids.contains($0.key) }
            seen = seen.filter { ids.contains($0.key) }
            initialCompletion = initialCompletion?.filter { ids.contains($0.key) }
            for row in values {
                let changed = previous[row.id]?.status != row.status || previous[row.id]?.statusAt != row.statusAt
                if changed, let open = destination?.store, open.sessionID == row.id,
                   open.snapshot != nil, open.snapshot?.activeTurnID == nil, open.acceptedTurnID == nil,
                   !open.sending, !open.syncing, open.timelineFailure == nil {
                    open.refresh()
                }
                if row.status.active {
                    checksLeft[row.id] = 3
                } else if row.status != .completed {
                    checksLeft[row.id] = nil
                } else if initialCompletion != nil && changed {
                    checksLeft[row.id] = 3
                }
            }
            if initialCompletion == nil {
                initialCompletion = Dictionary(uniqueKeysWithValues: values.filter { $0.status == .completed }.map { ($0.id, $0.statusAt) })
            }
            // A completed Turn alone does not imply that a reply was delivered.
            for row in values where row.status == .completed && checksLeft[row.id] != nil {
                guard valid() else { return }
                guard let snapshot = try? await service.snapshot(sessionID: row.id), valid(),
                      snapshot.activeTurnID == nil, let turn = snapshot.completedTurnIDs.last else { continue }
                // History may lag the directory. Bound retries for unchanged replies.
                let remaining = checksLeft[row.id] ?? 0
                checksLeft[row.id] = remaining > 1 ? remaining - 1 : nil
                if let baseline = initialCompletion?[row.id], seen[row.id] == nil {
                    let time = snapshot.messages.last { $0.turnID == turn && $0.isFinalAnswer }?.completedAt
                    guard let time, time.timeIntervalSince1970 > Double(baseline) else { continue }
                }
                if snapshot.sideAnswer != nil, seen[row.id] != turn {
                    checksLeft[row.id] = nil
                    unread.insert(row.id)
                }
            }
        } catch {
            guard valid() else { return }
            available = false
            if let error = error as? ServiceError, error == .forbidden || error == .unauthorized {
                reset(for: nil)
                _ = parent.scope.explain(error, fallback: "")
            }
        }
    }

    func priority(_ row: SideChat) -> Int {
        if row.status == .waitingUserAction { return 0 }
        if unread.contains(row.id) { return 1 }
        return row.status.active ? 2 : 3
    }

    var sorted: [SideChat] {
        rows.sorted {
            let a = priority($0), b = priority($1)
            return a == b ? $0.statusAt > $1.statusAt : a < b
        }
    }
}

extension ConversationStore {
    var sideRoot: SideRoot? {
        guard isStandard, child == nil, primaryAgentID == nil, !isSide, provider == "kernel",
              let sessionID, project?.available != false, scope.drafts.isCurrent, let snapshot,
              snapshot.activeTurnID != nil || !snapshot.completedTurnIDs.isEmpty,
              scope.service is any SideChatServing else { return nil }
        return SideRoot(id: sessionID, generation: snapshot.historyGeneration)
    }

    var canOpenSide: Bool {
        sideRoot != nil && sides.available && !sending && !syncing && timelineFailure == nil &&
            draft.pending == nil && draftFailure == nil
    }

    static func sideQuestion(_ text: String) -> String? {
        guard text.prefix(5).lowercased() == "/side" else { return nil }
        let rest = text.dropFirst(5)
        guard rest.isEmpty || rest.first?.isWhitespace == true else { return nil }
        return rest.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    func openSide(_ saved: SideChat? = nil, question: String = "") {
        guard let root = sideRoot, sides.available, saved != nil || canOpenSide else { return }
        if let saved, !sides.rows.contains(saved) { return }
        sides.beginMain(snapshot)
        let side = ConversationStore(scope: scope, session: nil, project: project, parent: self,
                                     root: root, savedSide: saved)
        side.sideReadingPosition = sides.takePosition(saved?.id)
        guard saved == nil else {
            sides.destination = SideDestination(store: side, submit: false)
            return
        }
        let submit = !question.isEmpty && side.draft.text.isEmpty && side.draft.attachments.isEmpty &&
            side.draft.pending == nil && side.draftFailure == nil
        if submit { side.setText(question); side.flush() }
        if question.isEmpty || submit && side.draftFailure == nil {
            setText("")
            flush()
        }
        sides.destination = SideDestination(store: side, submit: submit && side.draftFailure == nil)
    }

    var answerForMain: String? {
        guard let parent, parent.sideRoot == root, !parent.syncing, !parent.sending,
              parent.snapshot?.activeTurnID == nil, parent.draft.pending == nil,
              parent.acceptedTurnID == nil, parent.timelineFailure == nil, parent.draftFailure == nil,
              timelineFailure == nil, !syncing, !sending, acceptedTurnID == nil,
              let answer = snapshot?.sideAnswer else { return nil }
        let text = answer.hasPrefix("/") ? "> " + answer : answer
        guard parent.draft.text != text, !parent.draft.text.hasSuffix("\n\n" + text) else { return nil }
        return text
    }

    func appendToMain() {
        guard let parent, let answer = answerForMain else { return }
        let existing = parent.draft.text
        parent.setText(existing.isEmpty ? answer : existing + "\n\n" + answer)
        parent.flush()
        parent.sides.destination = nil
    }
}

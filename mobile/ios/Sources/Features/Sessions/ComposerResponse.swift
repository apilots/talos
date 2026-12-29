import TalosModels

enum ComposerResponse: Equatable {
    enum Operation { case model, clear, compact }
    case status
    case clearing
    case cleared
    case modelChanged
    case compacting(String)
    case compactionFinished
    case compacted(String)
    case failure(Operation, String)

    var dismissalDelay: Duration? {
        switch self {
        case .cleared, .modelChanged: .milliseconds(3500)
        case .compactionFinished, .compacted("applied"), .compacted("no_changes"), .compacted("trimmed_fallback_applied"): .seconds(4)
        default: nil
        }
    }

    var running: Bool {
        switch self {
        case .compacting, .clearing: true
        default: false
        }
    }
}

/// A previous history item, an automatic compaction or another turn cannot settle this request.
struct ManualCompaction {
    let previousTurnID: String?
    private(set) var turnID: String?

    mutating func observe(_ item: SessionCompaction?) -> ComposerResponse? {
        guard let item, item.trigger == "user_requested", item.turnID != previousTurnID,
              turnID == nil || turnID == item.turnID else { return nil }
        turnID = item.turnID
        if item.status == "cancelled" { return .compacted("cancelled") }
        if item.status == "failed" || item.stage == "failed" {
            return .compacted(item.outcome.flatMap {
                $0.hasPrefix("failed_") || $0 == "rejected_missing_summary" ? $0 : nil
            } ?? "failed")
        }
        guard item.status == "completed" || item.stage == "completed" else { return .compacting(item.stage) }
        return item.outcome.map(ComposerResponse.compacted) ?? .compactionFinished
    }
}

extension SessionSnapshot {
    var runningCompaction: ComposerResponse? {
        guard let compaction, compaction.turnID == activeTurnID, compaction.status == "running" else { return nil }
        return .compacting(compaction.stage)
    }
}

extension ConversationStore {
    func changeContext(_ action: SessionContextAction, sessionID id: String, manager: any SessionContextManaging) async {
        defer {
            if Task.isCancelled, composerResponse?.running == true { composerResponse = nil }
        }
        // While idle this device may have missed another client's compaction.
        // Without a fresh baseline, rely only on the command response.
        let baseline = action == .compact ? try? await scope.service.snapshot(sessionID: id) : nil
        guard !Task.isCancelled, scope.drafts.isCurrent, sessionID == id else { return }
        var operation = ManualCompaction(previousTurnID: baseline?.compaction?.turnID)
        var result: ComposerResponse?
        let observation = Task {
            guard let baseline else { return }
            do {
                for try await update in scope.service.updates(sessionID: id, after: baseline.lastEventID) {
                    guard !Task.isCancelled, scope.drafts.isCurrent, sessionID == id else { return }
                    guard let response = operation.observe(update.compaction) else { continue }
                    if !response.running { result = response; return }
                    composerResponse = response
                }
            } catch {
                // The command still settles independently. Read the persisted outcome below.
            }
        }
        defer { observation.cancel() }
        do {
            try await manager.changeContext(action, sessionID: id, projectID: projectID)
        } catch {
            guard !Task.isCancelled, scope.drafts.isCurrent, sessionID == id else { return }
            refresh()
            let message = scope.explain(error, fallback: "会话操作失败，请重试。")
            composerResponse = .failure(action == .compact ? .compact : .clear, message)
            return
        }
        guard scope.drafts.isCurrent, sessionID == id else { return }
        guard !Task.isCancelled else { return }
        if baseline != nil, result == nil {
            let current = try? await scope.service.snapshot(sessionID: id)
            if result == nil, let final = operation.observe(current?.compaction), !final.running { result = final }
        }
        guard scope.drafts.isCurrent, sessionID == id else { return }
        guard !Task.isCancelled else { return }
        refresh()
        if let result {
            composerResponse = result
        } else {
            composerResponse = action == .compact ? .compactionFinished : .cleared
        }
    }
}

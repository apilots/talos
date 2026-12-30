import Foundation
import TalosModels

enum ReplyProgress: Equatable {
    case checking, sending, confirming, thinking, waiting

    var label: String {
        switch self {
        case .checking: "正在确认模型和权限…"
        case .waiting: "等待回复…"
        case .sending: "发送中…"
        case .confirming: "正在确认送达…"
        case .thinking: "思考中…"
        }
    }
}

extension ConversationStore {
    // The admission response and the public user message travel independently.
    // Never put a provisional message into the authoritative transcript or queue.
    var outgoingText: String? {
        if let submittedText { return submittedText }
        guard let request = draft.pending, request.followUpTurnID == nil,
              sending || draft.pendingTurnID != nil else { return nil }
        if let snapshot, let active = snapshot.activeTurnID {
            // A Primary may announce its turn before the input or admission arrives.
            guard primaryAgentID != nil else { return nil }
            if let turn = draft.pendingTurnID {
                if snapshot.hasPublishedPrompt(turn, messageID: draft.pendingMessageID) { return nil }
            } else if snapshot.messages.contains(where: { $0.matchesPending(request, in: active) }) {
                return nil
            }
        }
        return displayText(request)
    }

    var replyProgress: ReplyProgress? {
        guard child == nil, timelineFailure == nil, !interrupting,
              (primaryAgentID != nil && approval.acknowledged) ||
              (snapshot?.waitingForInput != true && snapshot?.pendingAction == nil),
              snapshot?.runningCompaction == nil else { return nil }
        let pending: ReplyProgress = primaryAgentID == nil ? .waiting : .thinking
        if primaryAgentID != nil && approval.acknowledged { return .thinking }
        if let acceptedTurnID, acceptedTurnID != snapshot?.activeTurnID { return pending }
        if let snapshot, let turn = snapshot.activeTurnID {
            return snapshot.turnDisplayStarted(turn) ? nil : pending
        }
        if submittedText != nil { return pending }
        if draft.pendingTurnID != nil { return .confirming }
        guard sending, draft.pending?.followUpTurnID == nil else { return nil }
        return creating && catalogLoading ? .checking : .sending
    }

    // An open SSE connection can go quiet on a mobile network. Only reconcile
    // an unchanged active turn. A late read must never overwrite a newer event.
    func checkQuietTeamTurn(after delay: Duration = .seconds(8)) async {
        guard primaryAgentID != nil, let sessionID else { return }
        let revision = refreshID
        while !Task.isCancelled, scope.drafts.isCurrent, refreshID == revision {
            guard let previous = snapshot, let turn = previous.activeTurnID else { return }
            do { try await Task.sleep(for: delay) } catch { return }
            guard !Task.isCancelled, scope.drafts.isCurrent, refreshID == revision else { return }
            guard timelineFailure == nil else { return }
            guard !syncing, previous == snapshot else { continue }
            do {
                let current = try await scope.service.snapshot(sessionID: sessionID)
                guard !Task.isCancelled, scope.drafts.isCurrent, refreshID == revision else { return }
                guard previous == snapshot else { continue }
                if current.activeTurnID != turn || current.lastEventID != previous.lastEventID ||
                    current.messages != previous.messages || current.pendingAction != previous.pendingAction ||
                    current.agentReceipts != previous.agentReceipts {
                    // Restart from a coherent cursor instead of merging two streams.
                    refresh()
                    return
                }
            } catch {
                guard !Task.isCancelled, scope.drafts.isCurrent, refreshID == revision,
                      previous == snapshot else { return }
                refresh()
                return
            }
        }
    }
}

private extension SessionMessage {
    // An unrelated turn may arrive while the send response is still in flight.
    func matchesPending(_ request: TurnSubmission, in turn: String) -> Bool {
        guard turnID == turn, role == .user, steering == nil,
              text.trimmingCharacters(in: .whitespacesAndNewlines) ==
                request.text.trimmingCharacters(in: .whitespacesAndNewlines) else { return false }
        let ids = parts.compactMap { part -> String? in
            if case .fileReference(let id) = part { return id }
            return nil
        }
        return ids == request.attachments.map(\.id)
    }
}

extension SessionSnapshot {
    func hasPublishedPrompt(_ turn: String, messageID: String? = nil) -> Bool {
        let expected = messageID.map { SessionMessage.projectedID(turnID: turn, messageID: $0) }
        return completedTurnIDs.contains(turn) || messages.contains { message in
            (expected == nil || message.id == expected) &&
            message.turnID == turn && message.role == .user && message.steering == nil &&
                message.parts.contains { part in
                    if case .text(let text) = part { return !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
                    return true
                }
        }
    }

    fileprivate func turnDisplayStarted(_ turn: String) -> Bool {
        if turnFailures[turn] != nil || agentReceipts.contains(where: { $0.turnID == turn }) { return true }
        if executions.contains(where: {
            $0.turnID == turn && ($0.state != .running || !$0.steps.isEmpty || $0.hasReasoning || $0.isThinking)
        }) { return true }
        return messages.contains { message in
            message.turnID == turn && message.role == .assistant && message.parts.contains {
                if case .text(let text) = $0 { return !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
                return true
            }
        }
    }
}

extension ConversationStore {
    var teamStopTurnID: String? {
        guard primaryAgentID != nil, let snapshot, let id = snapshot.activeTurnID,
              !id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !snapshot.completedTurnIDs.contains(id), !snapshot.cancellationRequested,
              !snapshot.waitingForInput, snapshot.pendingAction == nil, !sending, !syncing,
              !reconnecting, timelineFailure == nil, !approval.acknowledged,
              acceptedTurnID == nil || acceptedTurnID == id,
              draft.pendingTurnID == nil || draft.pendingTurnID == id else { return nil }
        return id
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

struct ReplyProgressIndicator: View {
    let progress: ReplyProgress

    var body: some View {
        HStack(spacing: 8) {
            ProgressView().controlSize(.small)
            Text(LocalizedStringKey(progress.label)).font(.subheadline)
        }
        .foregroundStyle(TalosPalette.dim)
        .accessibilityElement(children: .combine)
    }
}
#endif

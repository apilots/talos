import TalosModels
import Observation

/// Only the current authoritative action can be answered. An acknowledgement is not completion.
@MainActor @Observable
package final class ApprovalStore {
    package private(set) var current: PendingAction?
    package private(set) var submitting = false
    package private(set) var error: ServiceError?
    package private(set) var acknowledged = false
    private var generation = 0

    package init() {}

    package func reconcile(_ snapshot: SessionSnapshot, sessionID: String?) {
        let next = snapshot.pendingAction.flatMap { action in
            snapshot.waitingForInput && action.sessionID == sessionID && action.turnID == snapshot.activeTurnID
                ? action : nil
        }
        guard current != next else { return }
        generation += 1
        current = next
        error = nil
        acknowledged = false
    }

    /// The caller refreshes after all attempts, including a lost response. Never replay a decision.
    package func submit(_ action: PendingAction, response: ActionResponse,
                        service: any ApprovalServing) async -> Bool {
        guard !Task.isCancelled, current == action, !submitting, !acknowledged, action.allows(response) else { return false }
        let revision = generation
        submitting = true
        error = nil
        defer { submitting = false }
        do {
            try await service.resolve(action, response: response)
            if revision == generation { acknowledged = true }
        } catch {
            if revision == generation { self.error = error as? ServiceError ?? .network }
        }
        return true
    }
}

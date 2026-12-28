import Foundation
import Observation
import TalosModels

@MainActor @Observable
final class SwarmStore {
    private(set) var tasks: [SessionSwarm] = []
    private(set) var submitting = false
    private(set) var stale = false
    private(set) var loaded = false
    private(set) var refresh = 0
    private(set) var failure: String?
    private var attempt: Attempt?

    private struct Attempt {
        let taskID: String
        let revision: SessionSwarm.Revision
        let action: SessionSwarm.Action
        let id = UUID()
    }

    func selected(_ id: String?) -> SessionSwarm? {
        tasks.first { $0.id == id } ?? tasks.first { $0.status == .pendingConfirmation }
            ?? tasks.first { $0.status.isLive } ?? tasks.first
    }

    func reset() {
        loaded = false
        tasks = []
        attempt = nil
        submitting = false
        stale = false
        failure = nil
        refresh += 1
    }

    func load(_ reader: any SwarmReading, sessionID: String) async {
        let version = refresh
        do {
            let current = try await reader.swarms(sessionID: sessionID)
            guard !Task.isCancelled, version == refresh, !submitting else { return }
            loaded = true
            tasks = current
            stale = false
            if let attempt, !current.contains(where: {
                $0.id == attempt.taskID && $0.status.isLive && $0.revision == attempt.revision
            }) {
                self.attempt = nil
                failure = nil
            }
        } catch {
            guard !Task.isCancelled, version == refresh, !submitting else { return }
            if let error = error as? ServiceError, error == .forbidden || error == .unauthorized {
                tasks = []
            }
            stale = true
        }
    }

    func decide(_ action: SessionSwarm.Action, task: SessionSwarm,
                service: any SwarmControlling, sessionID: String) async {
        // Board posts and member progress can advance between rendering and tapping.
        // Bind the owner's action to the exact plan revision, not those transient fields.
        guard !submitting, !stale, let current = tasks.first(where: { $0.id == task.id }),
              current.revision == task.revision, current.status == task.status else { return }
        if attempt?.taskID != task.id || attempt?.revision != task.revision || attempt?.action != action {
            attempt = Attempt(taskID: task.id, revision: task.revision, action: action)
        }
        guard let id = attempt?.id else { return }
        submitting = true
        failure = nil
        defer {
            if attempt?.id == id {
                submitting = false
                if failure == nil { attempt = nil }
                // Even a failed response may follow a committed cancellation.
                refresh += 1
            }
        }
        do {
            let receipt = try await service.decideSwarm(sessionID: sessionID, task: current, action: action, requestID: id)
            guard attempt?.id == id, let index = tasks.firstIndex(of: current) else { return }
            tasks[index] = receipt
        } catch {
            guard attempt?.id == id else { return }
            failure = task.id
            stale = true
        }
    }
}

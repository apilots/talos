import TalosModels

/// Owned by one conversation. The sheet may open while its composer is still
/// waiting for the same provider catalog. Never cache completed reads.
@MainActor
final class SessionPreferenceReader {
    private struct Key: Equatable {
        let sessionID: String
        let provider: String
        let agentID: String?
        let refresh: Bool
    }

    private var request: (key: Key, task: Task<SessionPreferences, Error>)?

    func read(_ service: any SessionPreferencesServing, sessionID: String, provider: String,
              agentID: String? = nil, refresh: Bool = false) async throws -> SessionPreferences {
        try Task.checkCancellation()
        let key = Key(sessionID: sessionID, provider: provider, agentID: agentID, refresh: refresh)
        if let request, request.key == key, !request.task.isCancelled {
            let result = try await request.task.value
            try Task.checkCancellation()
            return result
        }

        let task = Task {
            try Task.checkCancellation()
            if let agentID {
                guard let primary = service as? any AgentPrimaryServing else { throw ServiceError.unavailable }
                return try await primary.agentPreferences(sessionID: sessionID, provider: provider, agentID: agentID, refresh: refresh)
            }
            return try await service.sessionPreferences(sessionID: sessionID, provider: provider, refresh: refresh)
        }
        request = (key, task)
        defer { if request?.task == task { request = nil } }
        return try await withTaskCancellationHandler {
            let result = try await task.value
            try Task.checkCancellation()
            return result
        } onCancel: {
            task.cancel()
        }
    }
}

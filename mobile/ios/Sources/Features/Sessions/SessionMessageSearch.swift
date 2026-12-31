import Foundation
import TalosModels

/// Do not retain transcript bodies or search private reasoning and tool arguments.
enum SessionMessageSearch {
    static func contains(_ query: String, sessionID: String, service: any SessionServing) async throws -> Bool {
        try Task.checkCancellation()
        var page = try await service.snapshot(sessionID: sessionID)
        let generation = page.historyGeneration
        var seen = Set<String>()
        while true {
            try Task.checkCancellation()
            if page.messages.contains(where: { $0.role != .system && $0.text.localizedStandardContains(query) }) {
                return true
            }
            guard let cursor = page.olderCursor else { return false }
            guard let history = service as? any SessionHistoryServing, seen.insert(cursor).inserted else {
                throw ServiceError.invalidResponse
            }
            page = try await history.olderHistory(sessionID: sessionID, cursor: cursor)
            guard generation == page.historyGeneration else { throw ServiceError.invalidResponse }
        }
    }
}

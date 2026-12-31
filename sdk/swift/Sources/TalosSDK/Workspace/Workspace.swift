import Foundation
import TalosModels
import TalosWire

extension GatewayClient: WorkspaceServing {
    func workspaceCall<T>(_ operation: () async throws -> T) async throws -> T {
        guard !nodeID.isEmpty, !userID.isEmpty else { throw ServiceError.invalidRequest }
        try Task.checkCancellation()
        do {
            let response = try await operation()
            try Task.checkCancellation()
            return response
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    public func memories(_ filter: MemoryFilter, cursor: String? = nil) async throws -> MemoryPage {
        if let start = filter.sinceAt, let end = filter.untilAt, start > end { throw ServiceError.invalidRequest }
        let query = filter.query.trimmingCharacters(in: .whitespacesAndNewlines)
        var request = Wire.MemoryEntryListRequest(limit: .value(50), nodeId: .value(nodeID))
        if let cursor { request.cursor = .value(cursor) }
        if !query.isEmpty { request.query = .value(query) }
        if let kind = filter.kind {
            guard let value = Wire.MemoryKind(rawValue: kind.rawValue) else { throw ServiceError.invalidRequest }
            request.kinds = .value([value])
        }
        if let since = filter.sinceAt { request.sinceAt = .value(since) }
        if let until = filter.untilAt { request.untilAt = .value(until) }
        let page = try await workspaceCall { try await api.memoryEntryList(request) }
        let entries = try page.data.map { row in
            try memoryEntry(id: row.memoryId, title: row.title, text: row.preview, kind: row.kind,
                            importance: row.importance, date: row.source.date, occurredAt: row.occurredAt)
        }
        let next = page.nextCursor.value.flatMap { $0.isEmpty ? nil : $0 }
        guard next == nil || next != cursor else { throw ServiceError.invalidResponse }
        return MemoryPage(entries: entries, nextCursor: next)
    }

    public func memory(_ entry: WorkspaceMemory) async throws -> WorkspaceMemory {
        guard entry.nodeID == nodeID, entry.userID == userID else { throw ServiceError.forbidden }
        guard !entry.id.isEmpty else { throw ServiceError.invalidRequest }
        let row = try await workspaceCall {
            try await api.memoryGet(.init(memoryId: entry.id, nodeId: .value(nodeID))).memory
        }
        guard row.memoryId == entry.id else { throw ServiceError.invalidResponse }
        return try memoryEntry(id: row.memoryId, title: row.title, text: row.body, kind: row.kind,
                               importance: row.importance, date: row.source.date, occurredAt: row.occurredAt)
    }

    private func memoryEntry(id: String, title: String, text: String, kind: Wire.MemoryKind,
                             importance: Wire.MemoryImportance, date: String, occurredAt: Int64) throws -> WorkspaceMemory {
        guard !id.isEmpty, let kind = WorkspaceMemory.Kind(rawValue: kind.rawValue),
              let importance = WorkspaceMemory.Importance(rawValue: importance.rawValue) else {
            throw ServiceError.invalidResponse
        }
        return WorkspaceMemory(nodeID: nodeID, userID: userID, id: id, title: title, text: text, kind: kind,
                               importance: importance, sourceDate: date, occurredAt: occurredAt)
    }
}

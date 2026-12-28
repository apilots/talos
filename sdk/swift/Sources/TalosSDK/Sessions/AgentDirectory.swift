import Foundation
import TalosModels
import TalosWire

extension GatewayClient: AgentDirectoryServing {
    public func agentDirectory() async throws -> [AgentDirectoryEntry] {
        guard !nodeID.isEmpty else { throw ServiceError.invalidRequest }
        var entries: [AgentDirectoryEntry] = []
        var ids = Set<String>()
        var cursors = Set<String>()
        var cursor: GatewayField<String> = .absent
        while true {
            try Task.checkCancellation()
            let page: Wire.AgentListResponse
            do {
                page = try await api.agentList(.init(cursor: cursor, limit: .value(100), nodeId: .value(nodeID)))
            } catch let error as GatewayAPIError {
                throw error.serviceError
            }
            for row in page.data {
                let ref = row.agentRef
                guard ref.nodeId == nodeID else { throw ServiceError.forbidden }
                if let owner = row.metadata.value?.agentRef {
                    guard owner.nodeId == nodeID, owner.agentId == ref.agentId else { throw ServiceError.forbidden }
                }
                guard !ref.agentId.isEmpty else { throw ServiceError.invalidResponse }
                guard ids.insert(ref.agentId).inserted else { continue }
                entries.append(AgentDirectoryEntry(
                    id: ref.agentId, name: row.name, providerKind: row.providerKind.rawValue,
                    enabled: row.enabled, available: row.available, system: row.system,
                    lastActivity: row.activity.value.map { Date(timeIntervalSince1970: Double($0.lastActivityAt)) }
                ))
            }
            guard let next = page.nextCursor.value, !next.isEmpty else { return entries }
            guard cursors.insert(next).inserted else { throw ServiceError.invalidResponse }
            cursor = .value(next)
        }
    }
}

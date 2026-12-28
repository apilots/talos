import TalosModels
import Foundation

extension GatewayClient {
    public func subagents(sessionID: String) async throws -> [SessionChild] {
        let route = try GatewayRoute.sessionSubagents(sessionID)
        var cursors = Set<String>()
        var ids = Set<String>()
        var results: [SessionChild] = []
        var cursor: String?
        repeat {
            try Task.checkCancellation()
            var query = [URLQueryItem(name: "limit", value: "32")]
            if let cursor { query.append(URLQueryItem(name: "cursor", value: cursor)) }
            let page: ChildPage = try await get(route, query: query)
            for row in page.data {
                let child = row.subagent
                guard !child.sessionId.isEmpty, child.sessionId != sessionID,
                      let status = SessionChild.Status(rawValue: row.status) else {
                    throw ServiceError.invalidResponse
                }
                guard ids.insert(child.sessionId).inserted else { continue }
                results.append(SessionChild(id: child.sessionId, path: child.path, status: status,
                                            statusAt: Date(timeIntervalSince1970: Double(row.statusAt))))
            }
            cursor = page.nextCursor
            if let cursor, cursor.isEmpty || !cursors.insert(cursor).inserted { throw ServiceError.invalidResponse }
        } while cursor != nil
        return results
    }
}

private struct ChildPage: Decodable {
    struct Row: Decodable {
        struct Reference: Decodable {
            let sessionId: String
            let path: String
        }
        let subagent: Reference
        let status: String
        let statusAt: Int64
    }
    let data: [Row]
    let nextCursor: String?
}

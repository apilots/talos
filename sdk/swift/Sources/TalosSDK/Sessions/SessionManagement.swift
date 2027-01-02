import Foundation
import TalosModels
import TalosWire

extension GatewayClient: SessionManaging {
    public func pinnedSessions(projectID: String?) async throws -> [SessionSummary] {
        guard projectID?.isEmpty != true else { throw ServiceError.invalidRequest }
        var rows: [SessionSummary] = []
        var ids = Set<String>()
        var cursors = Set<String>()
        var cursor: String?
        return try await workspaceCall {
            repeat {
                try Task.checkCancellation()
                let page = try await api.sessionList(.init(
                    after: cursor.map { .value($0) } ?? .absent, limit: .value(50),
                    nodeId: .value(nodeID), pinned: .value(true),
                    projectId: projectID.map { .value($0) } ?? .absent
                ))
                for row in page.sessions {
                    guard row.userId == userID, row.nodeId == nodeID,
                          projectID == nil || row.projectId.value == projectID else { throw ServiceError.forbidden }
                    guard row.boundAgentId.value == nil, row.sessionKind == .standard else { continue }
                    guard row.pinned == true, !row.id.isEmpty else { throw ServiceError.invalidResponse }
                    guard ids.insert(row.id).inserted else { continue }
                    rows.append(SessionSummary(id: row.id, title: row.title,
                        lastActivity: Date(timeIntervalSince1970: Double(row.lastActivity) / 1000),
                        hasActiveTurn: row.hasActiveTurn, providerKind: row.providerKind.rawValue,
                        projectID: row.projectId.value, pinned: row.pinned, sessionKind: row.sessionKind.rawValue))
                }
                cursor = page.nextCursor.value
                if let cursor, cursor.isEmpty || !cursors.insert(cursor).inserted {
                    throw ServiceError.invalidResponse
                }
            } while cursor != nil
            return rows
        }
    }

    public func actions(sessionID: String, projectID: String?) async throws -> SessionActionState {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        return try await workspaceCall {
            let row = try await api.sessionGet(.init(passive: true, sessionId: sessionID)).session
            guard row.userId == userID, row.nodeId == nodeID, row.boundAgentId.value == nil,
                  row.projectId.value == projectID else { throw ServiceError.forbidden }
            guard row.id == sessionID, let pinned = row.pinned else { throw ServiceError.invalidResponse }
            let context = row.usage?.context.value
            return SessionActionState(
                title: row.title, pinned: pinned,
                canFork: row.sessionKind == .standard && row.modelSelection.agentOptions.value == nil,
                contextWindowTokens: context.map { Int(clamping: $0.contextWindowTokens) },
                contextUsedTokens: context.map { Int(clamping: $0.usedTokens) },
                sessionTotalTokens: row.usage.map { Int(clamping: $0.tokens.total_tokens) }
            )
        }
    }

    public func fork(sessionID: String, projectID: String?, turnID: String, requestID: String) async throws -> String {
        guard !sessionID.isEmpty, !turnID.isEmpty, !requestID.isEmpty else { throw ServiceError.invalidRequest }
        return try await workspaceCall {
            let child = try await api.sessionFork(.init(atTurnId: turnID, requestId: requestID, sessionId: sessionID))
            guard child.userId == userID, child.nodeId == nodeID, child.projectId.value == projectID,
                  child.boundAgentId.value == nil, child.sessionKind == .standard else { throw ServiceError.forbidden }
            guard !child.id.isEmpty, child.id != sessionID else { throw ServiceError.invalidResponse }
            return child.id
        }
    }

    public func renameSession(_ title: String, sessionID: String, projectID: String?) async throws -> String {
        let name = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, name != "Untitled Session" else { throw ServiceError.invalidRequest }
        _ = try await actions(sessionID: sessionID, projectID: projectID)
        try Task.checkCancellation()
        return try await workspaceCall {
            let row = try await api.sessionPatch(.init(sessionId: sessionID, title: .value(name))).session
            guard row.userId == userID, row.nodeId == nodeID, row.projectId.value == projectID,
                  row.boundAgentId.value == nil else { throw ServiceError.forbidden }
            guard row.id == sessionID, row.title == name else { throw ServiceError.invalidResponse }
            return row.title
        }
    }

    public func setPinned(_ pinned: Bool, sessionID: String) async throws {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        try await workspaceCall {
            let row = try await api.sessionPatch(.init(pinned: .value(pinned), sessionId: sessionID)).session
            guard row.userId == userID, row.nodeId == nodeID, row.boundAgentId.value == nil else {
                throw ServiceError.forbidden
            }
            guard row.id == sessionID, row.pinned == pinned else { throw ServiceError.invalidResponse }
        }
    }

    public func deleteSession(sessionID: String) async throws {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        try await workspaceCall {
            guard try await api.sessionDelete(.init(sessionId: sessionID)).success else {
                throw ServiceError.invalidResponse
            }
        }
    }
}

extension GatewayClient: SessionArtifactsServing {
    public func sessionFiles(_ category: SessionFileCategory, sessionID: String,
                      projectID: String?, cursor: String?) async throws -> SessionFilesPage {
        guard !sessionID.isEmpty, projectID?.isEmpty != true, cursor?.isEmpty != true else {
            throw ServiceError.invalidRequest
        }
        return try await workspaceCall {
            if cursor == nil {
                let row = try await api.sessionGet(.init(passive: true, sessionId: sessionID)).session
                guard row.id == sessionID, row.nodeId == nodeID, row.userId == userID,
                      row.projectId.value == projectID, row.boundAgentId.value == nil else { throw ServiceError.forbidden }
            }
            let items: [SessionFileItem]
            let next: String?
            switch category {
            case .published:
                let page = try await api.artifactList(.init(cursor: cursor.map { .value($0) } ?? .absent,
                                                            limit: .value(50), sessionId: .value(sessionID)))
                items = try page.data.compactMap { entry -> SessionFileItem? in
                    guard entry.status == .saved, let file = entry.file.value else { return nil }
                    return SessionFileItem(category: category, file: try attachment(file, projectID: projectID),
                                           date: Date(timeIntervalSince1970: Double(entry.createdAt)),
                                           title: entry.title.value)
                }
                next = page.nextCursor.value
            case .uploads:
                let page = try await api.sessionAttachments(sessionID: sessionID, cursor: cursor)
                items = try page.data.map { row in
                    SessionFileItem(category: category, file: try attachment(row, projectID: projectID),
                                    date: Date(timeIntervalSince1970: Double(row.createdAt)))
                }
                next = page.nextCursor.value
            }
            guard next == nil || (next != cursor && next?.isEmpty == false) else { throw ServiceError.invalidResponse }
            return SessionFilesPage(items: items, nextCursor: next)
        }
    }

    private func attachment(_ row: Wire.FileInfo, projectID: String?) throws -> SessionAttachment {
        let item = try projectAttachment(row)
        guard item.matches(projectID: projectID) else { throw ServiceError.forbidden }
        return item
    }
}

extension GatewayClient: SessionContextManaging {
    public func changeContext(_ action: SessionContextAction, sessionID: String, projectID: String?) async throws {
        // Verify ownership before mutating a session, including when the active computer changed.
        _ = try await actions(sessionID: sessionID, projectID: projectID)
        try Task.checkCancellation()
        try await workspaceCall {
            let row: Wire.SessionInfo
            switch action {
            case .clear: row = try await api.sessionClear(.init(sessionId: sessionID)).session
            case .compact: row = try await api.sessionCompact(.init(sessionId: sessionID)).session
            }
            guard row.id == sessionID, row.userId == userID, row.nodeId == nodeID,
                  row.projectId.value == projectID, row.boundAgentId.value == nil else {
                throw ServiceError.invalidResponse
            }
        }
    }
}

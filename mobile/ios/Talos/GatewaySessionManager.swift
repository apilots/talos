import Foundation
import SessionsFeature
import TalosModels
import TalosSDK

struct GatewaySessionManager: SessionManaging {
    let api: GatewayAPI
    let userID: String
    let nodeID: String

    func pinnedSessions(projectID: String?) async throws -> [SessionSummary] {
        guard projectID?.isEmpty != true else { throw ServiceError.invalidRequest }
        var rows: [SessionSummary] = []
        var ids = Set<String>()
        var cursors = Set<String>()
        var cursor: String?
        do {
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
                    guard row.boundAgentId.value == nil else { continue }
                    guard row.pinned == true, !row.id.isEmpty else { throw ServiceError.invalidResponse }
                    guard ids.insert(row.id).inserted else { continue }
                    rows.append(SessionSummary(id: row.id, title: row.title,
                        lastActivity: Date(timeIntervalSince1970: Double(row.lastActivity) / 1000),
                        hasActiveTurn: row.hasActiveTurn, providerKind: row.providerKind.rawValue,
                        projectID: row.projectId.value, pinned: row.pinned))
                }
                cursor = page.nextCursor.value
                if let cursor, cursor.isEmpty || !cursors.insert(cursor).inserted {
                    throw ServiceError.invalidResponse
                }
            } while cursor != nil
            return rows
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    func actions(sessionID: String, projectID: String?) async throws -> SessionActionState {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        do {
            let row = try await api.sessionGet(.init(passive: true, sessionId: sessionID)).session
            guard row.userId == userID, row.nodeId == nodeID, row.boundAgentId.value == nil,
                  row.projectId.value == projectID else { throw ServiceError.forbidden }
            guard row.id == sessionID, let pinned = row.pinned else { throw ServiceError.invalidResponse }
            let context = row.usage?.context.value
            return SessionActionState(
                title: row.title, pinned: pinned,
                canFork: row.sessionKind == .standard && row.modelSelection.agentOptions.value == nil,
                contextWindowTokens: context.map { Int($0.contextWindowTokens) },
                contextUsedTokens: context.map { Int($0.usedTokens) },
                sessionTotalTokens: row.usage.map { Int($0.tokens.total_tokens) }
            )
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    func fork(sessionID: String, projectID: String?, turnID: String, requestID: String) async throws -> String {
        guard !sessionID.isEmpty, !turnID.isEmpty, !requestID.isEmpty else { throw ServiceError.invalidRequest }
        do {
            let child = try await api.sessionFork(.init(atTurnId: turnID, requestId: requestID, sessionId: sessionID))
            guard child.userId == userID, child.nodeId == nodeID, child.projectId.value == projectID,
                  child.boundAgentId.value == nil, child.sessionKind == .standard else { throw ServiceError.forbidden }
            guard !child.id.isEmpty, child.id != sessionID else { throw ServiceError.invalidResponse }
            return child.id
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    func renameSession(_ title: String, sessionID: String, projectID: String?) async throws -> String {
        let name = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, name != "Untitled Session" else { throw ServiceError.invalidRequest }
        _ = try await actions(sessionID: sessionID, projectID: projectID)
        try Task.checkCancellation()
        do {
            let row = try await api.sessionPatch(.init(sessionId: sessionID, title: .value(name))).session
            guard row.userId == userID, row.nodeId == nodeID, row.projectId.value == projectID,
                  row.boundAgentId.value == nil else { throw ServiceError.forbidden }
            guard row.id == sessionID, row.title == name else { throw ServiceError.invalidResponse }
            return row.title
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    func setPinned(_ pinned: Bool, sessionID: String) async throws {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        do {
            let row = try await api.sessionPatch(.init(pinned: .value(pinned), sessionId: sessionID)).session
            guard row.userId == userID, row.nodeId == nodeID, row.boundAgentId.value == nil else {
                throw ServiceError.forbidden
            }
            guard row.id == sessionID, row.pinned == pinned else { throw ServiceError.invalidResponse }
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    func deleteSession(sessionID: String) async throws {
        guard !sessionID.isEmpty else { throw ServiceError.invalidRequest }
        do {
            guard try await api.sessionDelete(.init(sessionId: sessionID)).success else {
                throw ServiceError.invalidResponse
            }
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }
}

extension GatewaySessionManager: SessionArtifactsServing {
    func sessionFiles(_ category: SessionFileCategory, sessionID: String,
                      projectID: String?, cursor: String?) async throws -> SessionFilesPage {
        guard !sessionID.isEmpty, projectID?.isEmpty != true, cursor?.isEmpty != true else {
            throw ServiceError.invalidRequest
        }
        do {
            if cursor == nil {
                let row = try await api.sessionGet(.init(passive: true, sessionId: sessionID)).session
                guard row.id == sessionID, row.nodeId == nodeID, row.userId == userID,
                      row.projectId.value == projectID, row.boundAgentId.value == nil else { throw ServiceError.forbidden }
            }
            switch category {
            case .published:
                let page = try await api.artifactList(.init(cursor: cursor.map { .value($0) } ?? .absent,
                                                            limit: .value(50), sessionId: .value(sessionID)))
                let items = try page.data.compactMap { entry -> SessionFileItem? in
                    guard entry.status == .saved, let file = entry.file.value else { return nil }
                    return SessionFileItem(category: category, file: try attachment(file, projectID: projectID),
                                           date: Date(timeIntervalSince1970: Double(entry.createdAt)),
                                           title: entry.title.value)
                }
                return SessionFilesPage(items: items, nextCursor: page.nextCursor.value)
            case .uploads:
                let page = try await api.sessionAttachments(sessionID: sessionID, cursor: cursor)
                return try SessionFilesPage(items: page.data.map { row in
                    SessionFileItem(category: category, file: try attachment(row, projectID: projectID),
                                    date: Date(timeIntervalSince1970: Double(row.createdAt)))
                }, nextCursor: page.nextCursor.value)
            }
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    private func attachment(_ row: Wire.FileInfo, projectID: String?) throws -> SessionAttachment {
        let owner: String?
        switch row.scope {
        case .personal: owner = nil
        case .project(let id): owner = id
        }
        guard !row.fileId.isEmpty, !row.originalFilename.isEmpty, !row.mimeType.isEmpty else {
            throw ServiceError.invalidResponse
        }
        let item = SessionAttachment(id: row.fileId, userID: userID, computerID: nodeID, projectID: owner,
                                     filename: row.originalFilename, mimeType: row.mimeType, sizeBytes: row.sizeBytes)
        guard item.matches(projectID: projectID) else { throw ServiceError.forbidden }
        return item
    }
}

extension GatewaySessionManager: SessionContextManaging {
    func changeContext(_ action: SessionContextAction, sessionID: String, projectID: String?) async throws {
        // Verify ownership before mutating a session, including when the active computer changed.
        _ = try await actions(sessionID: sessionID, projectID: projectID)
        do {
            let row: Wire.SessionInfo
            switch action {
            case .clear: row = try await api.sessionClear(.init(sessionId: sessionID)).session
            case .compact: row = try await api.sessionCompact(.init(sessionId: sessionID)).session
            }
            guard row.id == sessionID, row.userId == userID, row.nodeId == nodeID,
                  row.projectId.value == projectID, row.boundAgentId.value == nil else {
                throw ServiceError.invalidResponse
            }
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }
}

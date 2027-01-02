import Foundation
import TalosModels
import TalosWire

extension GatewayClient: SideChatServing {
    public func sideChats(rootID: String) async throws -> [SideChat] {
        guard !rootID.isEmpty else { throw ServiceError.invalidRequest }
        var ids = Set<String>()
        var cursors = Set<String>()
        var sides: [SideChat] = []
        var cursor: String?
        repeat {
            try Task.checkCancellation()
            let page = try await workspaceCall {
                try await api.sessionSubagents(.init(cursor: cursor.map { .value($0) } ?? .absent,
                    limit: .value(32), sessionId: rootID, sides: .value(true)))
            }
            for row in page.data {
                let id = row.subagent.sessionId
                guard !id.isEmpty, id != rootID, row.subagent.parent.sessionId == rootID,
                      let info = row.side.value,
                      let permission = SessionPermissionMode(rawValue: info.effectiveMode.rawValue),
                      let status = SessionChild.Status(rawValue: row.status.rawValue) else {
                    throw ServiceError.invalidResponse
                }
                guard ids.insert(id).inserted else { continue }
                let ref = row.modelSelection.modelRef
                sides.append(SideChat(id: id, title: info.title, status: status, statusAt: row.statusAt,
                    model: SessionModel(provider: ref.provider, modelID: ref.id, name: ref.id),
                    effort: row.modelSelection.reasoningEffort.value?.rawValue, permission: permission))
            }
            cursor = page.nextCursor.value
            if let cursor, cursor.isEmpty || !cursors.insert(cursor).inserted { throw ServiceError.invalidResponse }
        } while cursor != nil
        return sides
    }

    // session/get is root-only. A saved Side's model is advertised in its directory entry.
    func validateSideAttachments(_ submission: TurnSubmission, rootID: String, sideID: String?) async throws {
        let files = submission.attachments
        guard Set(files.map(\.id)).count == files.count,
              files.allSatisfy({ $0.userID == userID && $0.computerID == nodeID &&
                  $0.matches(projectID: submission.projectID) }) else { throw ServiceError.forbidden }
        guard let sideID else { return try await validateAttachments(submission) }
        guard let saved = try await sideChats(rootID: rootID).first(where: { $0.id == sideID })
        else { throw ServiceError.forbidden }
        let catalog = try await sessionCatalog(provider: "kernel")
        let selected = submission.model ?? saved.model
        let kinds = catalog.choices.first { $0.model.id == selected.id }?.model.attachmentKinds
            ?? catalog.agentAttachmentKinds ?? []
        try await validateReferences(submission, kinds: kinds)
    }

    public func askSide(rootID: String, sideID: String?, submission: TurnSubmission) async throws -> SideAdmission {
        guard !rootID.isEmpty, sideID != rootID, sideID != "", submission.sessionID == (sideID ?? rootID),
              submission.activation == nil, submission.gitPlacement == nil,
              submission.providerKind == nil, submission.followUpTurnID == nil,
              !submission.requestID.isEmpty else { throw ServiceError.invalidRequest }
        var content: [Wire.AgentUserContent] = []
        if !submission.text.allSatisfy(\.isWhitespace) { content.append(.text(text: submission.text)) }
        if !submission.attachments.isEmpty {
            try await validateSideAttachments(submission, rootID: rootID, sideID: sideID)
            content += submission.attachments.map { .file(fileId: $0.id) }
        }
        guard !content.isEmpty else { throw ServiceError.invalidRequest }
        var request = Wire.SessionSideChatRequest(clientRequestId: submission.requestID,
            input: .init(content: content), sessionId: rootID, sideId: sideID.map { .value($0) } ?? .null)
        if let mode = submission.permissionMode {
            guard let value = Wire.UserPermissionMode(rawValue: mode.rawValue) else { throw ServiceError.invalidRequest }
            request.userPermissionMode = .value(value)
        }
        if let model = submission.model {
            var selection = Wire.ModelSelection(modelRef: .init(id: model.modelID, provider: model.provider))
            if let effort = submission.effort {
                guard model.efforts.contains(effort), let value = Wire.ReasoningEffort(rawValue: effort)
                else { throw ServiceError.invalidRequest }
                selection.reasoningEffort = .value(value)
            }
            request.modelSelection = .value(selection)
        } else if submission.effort != nil { throw ServiceError.invalidRequest }
        try Task.checkCancellation()
        let reply = try await workspaceCall { try await api.sessionSideChat(request) }
        guard !reply.sessionId.isEmpty, reply.sessionId != rootID, !reply.turnId.isEmpty,
              sideID == nil || sideID == reply.sessionId else { throw ServiceError.invalidResponse }
        return SideAdmission(sessionID: reply.sessionId, turnID: reply.turnId)
    }
}

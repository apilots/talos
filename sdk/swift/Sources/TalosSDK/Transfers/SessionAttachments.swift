import Foundation
import TalosModels
import TalosWire

extension GatewayAPI {
    /// Only direct user uploads. A general file list also includes tool references.
    public func sessionAttachments(sessionID: String, cursor: String? = nil) async throws -> Wire.FileListResponse {
        guard !sessionID.isEmpty, cursor?.isEmpty != true else { throw ServiceError.invalidRequest }
        var params: [String: GatewayValue] = [
            "sessionId": .string(sessionID), "attachmentsOnly": .bool(true), "limit": .integer(50)
        ]
        if let cursor { params["cursor"] = .string(cursor) }
        return try await transport.call("file/list", params: .object(params)).decode(Wire.FileListResponse.self)
    }
}

extension GatewayClient: AgentLibraryServing {
    public func agentFiles(agentID: String, sessionID: String, cursor: String?) async throws -> AttachmentPage {
        guard !agentID.isEmpty, !sessionID.allSatisfy(\.isWhitespace) else { throw ServiceError.invalidRequest }
        let row = try await boundSession(sessionID)
        guard row.boundAgentId.value == agentID else { throw ServiceError.forbidden }
        return try await attachmentPage(projectID: row.projectId.value, sessionID: sessionID, cursor: cursor)
    }
}

extension GatewayClient: AttachmentPreviewServing {
    public func uploadAttachment(filename: String, data: Data, projectID: String?,
                                 progress: UploadProgress? = nil) async throws -> SessionAttachment {
        try checkAttachmentScope(projectID)
        guard !filename.allSatisfy(\.isWhitespace), !filename.contains("/"), !filename.contains("\\"),
              filename.rangeOfCharacter(from: .controlCharacters) == nil, filename != ".", filename != ".."
        else { throw ServiceError.invalidRequest }
        let scope = projectID.map { Wire.FileScope.project(projectId: $0) } ?? .personal
        let upload = Wire.FileUploadRequest(filename: filename, metadata: [:], scope: scope, tags: [])
        do {
            let file = try await uploadFile(upload, data: data, progress: progress)
            return try projectAttachment(file)
        } catch let error as GatewayAPIError { throw error.serviceError }
    }

    public func attachments(projectID: String?, cursor: String? = nil) async throws -> AttachmentPage {
        try await attachmentPage(projectID: projectID, sessionID: nil, cursor: cursor)
    }

    private func attachmentPage(projectID: String?, sessionID: String?, cursor: String?) async throws -> AttachmentPage {
        try checkAttachmentScope(projectID)
        var request = Wire.FileListRequest(limit: .value(100))
        if let sessionID { request.sessionId = .value(sessionID) }
        if let cursor { request.cursor = .value(cursor) }
        // The project picker also accepts personal files. A project-only query would omit them.
        if projectID == nil { request.scope = .value(.personal) }
        do {
            let page = try await api.fileList(request)
            try Task.checkCancellation()
            var dates: [String: Date] = [:]
            let files = try page.data.compactMap { row -> SessionAttachment? in
                let file = try projectAttachment(row)
                guard file.matches(projectID: projectID), dates[file.id] == nil else { return nil }
                dates[file.id] = Date(timeIntervalSince1970: TimeInterval(row.createdAt))
                return file
            }
            let next = page.nextCursor.value.flatMap { $0.isEmpty ? nil : $0 }
            guard next == nil || next != cursor else { throw ServiceError.invalidResponse }
            return AttachmentPage(files: files, nextCursor: next, createdAt: dates)
        } catch let error as GatewayAPIError { throw error.serviceError }
    }

    public func attachment(fileID: String, projectID: String?) async throws -> SessionAttachment {
        try checkAttachmentScope(projectID)
        guard !fileID.allSatisfy(\.isWhitespace) else { throw ServiceError.invalidRequest }
        do {
            let row = try await api.fileRead(.init(fileId: fileID)).file
            try Task.checkCancellation()
            guard row.fileId == fileID else { throw ServiceError.invalidResponse }
            let file = try projectAttachment(row)
            guard file.matches(projectID: projectID) else { throw ServiceError.forbidden }
            return file
        } catch let error as GatewayAPIError { throw error.serviceError }
    }

    private func checkAttachmentScope(_ projectID: String?) throws {
        guard !userID.isEmpty, !nodeID.isEmpty, projectID?.allSatisfy(\.isWhitespace) != true
        else { throw ServiceError.invalidRequest }
        try Task.checkCancellation()
    }

    private func projectAttachment(_ file: Wire.FileInfo) throws -> SessionAttachment {
        let projectID: String?
        switch file.scope {
        case .personal: projectID = nil
        case .project(let id): projectID = id
        }
        guard !file.fileId.allSatisfy(\.isWhitespace), !file.originalFilename.isEmpty, !file.mimeType.isEmpty,
              projectID?.allSatisfy(\.isWhitespace) != true else { throw ServiceError.invalidResponse }
        return SessionAttachment(id: file.fileId, userID: userID, computerID: nodeID, projectID: projectID,
                                 filename: file.originalFilename, mimeType: file.mimeType, sizeBytes: file.sizeBytes)
    }

    /// Recheck staged references against the selected Computer before admitting a file-bearing Turn.
    func validateAttachments(_ submission: TurnSubmission) async throws {
        try checkAttachmentScope(submission.projectID)
        let provider: String
        var modelID = submission.model?.modelID
        var engine = submission.model?.provider
        if let initial = submission.providerKind {
            provider = initial
        } else {
            let row: Wire.SessionInfo
            do {
                row = try await api.sessionGet(.init(sessionId: submission.sessionID)).session
            } catch let error as GatewayAPIError { throw error.serviceError }
            guard row.id == submission.sessionID, row.nodeId == nodeID, row.userId == userID,
                  row.boundAgentId.value == nil, row.projectId.value == submission.projectID
            else { throw ServiceError.forbidden }
            provider = row.providerKind.rawValue
            if submission.model == nil {
                modelID = row.modelSelection.modelRef.id
                engine = row.modelSelection.modelRef.provider
            }
        }
        let catalog = try await sessionCatalog(provider: provider)
        let kinds: [String]
        if let modelID, !modelID.isEmpty {
            kinds = catalog.choices.first { $0.model.modelID == modelID && $0.model.provider == engine }?
                .model.attachmentKinds ?? catalog.agentAttachmentKinds ?? []
        } else {
            kinds = catalog.defaultAttachmentKinds
        }
        try await validateReferences(submission, kinds: kinds)
    }

    func validateReferences(_ submission: TurnSubmission, kinds: [String]) async throws {
        guard submission.attachments.allSatisfy({ kinds.contains($0.kind) }) else { throw ServiceError.invalidRequest }
        for expected in submission.attachments {
            let current = try await attachment(fileID: expected.id, projectID: submission.projectID)
            guard current == expected else { throw ServiceError.invalidRequest }
        }
    }
}

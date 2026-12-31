import Foundation
import TalosModels
import TalosWire

extension GatewayClient {
    /// Read only the authorized entry resource. Never follow a document's external links.
    public func preview(_ file: SessionAttachment, projectID: String?) async throws -> AttachmentPreview {
        guard file.userID == userID, file.computerID == nodeID, file.matches(projectID: projectID),
              try await attachment(fileID: file.id, projectID: projectID) == file else {
            throw ServiceError.forbidden
        }
        do {
            let descriptor = try await api.filePreviewPrepare(.init(source: .file(fileId: file.id)))
            guard !descriptor.previewId.isEmpty else { throw ServiceError.invalidResponse }
            let result: AttachmentPreview
            do {
                result = try await readEntry(descriptor)
            } catch {
                // Cleanup must still run when a presenting sheet was dismissed mid-read.
                _ = await Task { [api] in
                    try? await api.filePreviewClose(.init(previewId: descriptor.previewId))
                }.value
                throw error
            }
            _ = try await Task { [api] in
                try await api.filePreviewClose(.init(previewId: descriptor.previewId))
            }.value
            try Task.checkCancellation()
            return result
        } catch let error as GatewayAPIError { throw error.serviceError }
    }

    private func readEntry(_ descriptor: Wire.FilePreviewDescriptor) async throws -> AttachmentPreview {
        try Task.checkCancellation()
        guard Double(descriptor.expiresAt) > Date().timeIntervalSince1970 else {
            throw ServiceError.server(code: "previewExpired")
        }
        let mime = descriptor.metadata.mimeType.lowercased().split(separator: ";").first ?? ""
        let image = ["image/jpeg", "image/png", "image/webp", "image/heic", "image/gif"].contains(String(mime))
        guard image || mime.hasPrefix("text/") || mime == "application/json" || mime == "application/xml"
        else { return .unsupported }
        let limit = image ? 8 * 1024 * 1024 : 512 * 1024
        guard descriptor.metadata.sizeBytes <= limit else { return .tooLarge }
        var data = Data()
        let metadata = try await api.streamFilePreview(previewID: descriptor.previewId,
                                                       resourcePath: descriptor.entryPath) { part in
            guard part.metadata.sizeBytes <= limit else { throw ServiceError.invalidResponse }
            data.append(part.data)
        }
        guard metadata.mimeType == descriptor.metadata.mimeType,
              metadata.sizeBytes == descriptor.metadata.sizeBytes else { throw ServiceError.invalidResponse }
        if image { return .image(data) }
        guard let text = String(data: data, encoding: .utf8) else { return .unsupported }
        return .text(text)
    }
}

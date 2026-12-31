import Foundation
import TalosModels
import TalosWire

extension GatewayClient {
    public func uploadFile(
        _ request: Wire.FileUploadRequest, data: Data, progress: UploadProgress? = nil
    ) async throws -> Wire.FileInfo {
        try await api.uploadFile(request, data: data, progress: progress)
    }

    public func publishArtifact(
        _ request: Wire.ArtifactPublishRequest, data: Data, progress: UploadProgress? = nil
    ) async throws -> Wire.ArtifactPublishResponse {
        try await api.publishArtifact(request, data: data, progress: progress)
    }
}

extension GatewayAPI {
    /// HTTP sends multipart bytes directly and supports progress. RPC sends one Base64 message.
    public func uploadFile(
        _ request: Wire.FileUploadRequest, data: Data, progress: UploadProgress? = nil
    ) async throws -> Wire.FileInfo {
        try Task.checkCancellation()
        let metadata = try GatewayValue.encode(request)
        let file: Wire.FileInfo
        if let gateway = transport as? HTTPGateway {
            let result: Wire.FileUploadResponse = try await gateway.multipart(
                metadata, data: data, artifact: false, progress: progress
            )
            file = result.file
        } else {
            file = try await fileUpload(.init(dataBase64: data.base64EncodedString(), request: request)).file
        }
        guard try GatewayValue.encode(file.scope) == metadata["scope"], file.sizeBytes == data.count
        else { throw ServiceError.invalidResponse }
        return file
    }

    /// Keep the same request ID when reconciling an ambiguous publication.
    public func publishArtifact(
        _ request: Wire.ArtifactPublishRequest, data: Data, progress: UploadProgress? = nil
    ) async throws -> Wire.ArtifactPublishResponse {
        try Task.checkCancellation()
        let result: Wire.ArtifactPublishResponse
        if let gateway = transport as? HTTPGateway {
            result = try await gateway.multipart(
                GatewayValue.encode(request), data: data, artifact: true, progress: progress
            )
        } else {
            result = try await artifactPublish(.init(dataBase64: data.base64EncodedString(), request: request))
        }
        guard result.clientRequestId == request.clientRequestId else { throw ServiceError.invalidResponse }
        if case .talos(let id) = request.target, result.sessionId != id { throw ServiceError.invalidResponse }
        return result
    }

    public func downloadFile(fileID: String) async throws -> (file: Wire.FileInfo, data: Data) {
        let result = try await fileContent(.init(fileId: fileID))
        guard result.file.fileId == fileID, let bytes = Data(base64Encoded: result.dataBase64),
              bytes.count == result.file.sizeBytes else { throw ServiceError.invalidResponse }
        return (result.file, bytes)
    }
}

private extension HTTPGateway {
    func multipart<Response: Decodable>(
        _ metadata: GatewayValue, data: Data, artifact: Bool, progress: UploadProgress?
    ) async throws -> Response {
        guard access != .anonymous else { throw ServiceError.unauthorized }
        let body = try await http.upload(metadata, bytes: data, artifact: artifact, progress: progress)
        guard let response = try? JSONDecoder().decode(Response.self, from: body) else {
            throw ServiceError.invalidResponse
        }
        return response
    }
}

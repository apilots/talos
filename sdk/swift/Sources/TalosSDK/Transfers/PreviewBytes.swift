import Foundation
import TalosModels
import TalosWire

func validatePreviewResource(_ path: String, limit: UInt64) throws {
    let parts = path.split(separator: "/", omittingEmptySubsequences: false)
    guard limit <= previewReadLimit, !path.contains("\\"), !path.contains("\0"),
          parts.allSatisfy({ !$0.isEmpty && $0 != "." && $0 != ".." })
    else { throw ServiceError.invalidRequest }
}

extension GatewayAPI {
    public struct PreviewChunk: Sendable {
        public let metadata: Wire.FilePreviewMetadata
        public let offset: UInt64
        public let data: Data
    }

    /// A zero limit requests only current metadata. A short read can precede EOF.
    public func readFilePreviewBytes(
        previewID: String, resourcePath: String, offset: UInt64, limit: UInt64
    ) async throws -> PreviewChunk {
        try Task.checkCancellation()
        try validatePreviewResource(resourcePath, limit: limit)
        let value = try await filePreviewRead(.init(
            limit: UInt32(limit), offset: offset, previewId: previewID, resourcePath: resourcePath
        ))
        let metadata = value.metadata
        guard value.offset == offset, let bytes = Data(base64Encoded: value.dataBase64),
              bytes.count <= limit,
              bytes.isEmpty ? (limit == 0 || offset >= metadata.sizeBytes)
                : (offset < metadata.sizeBytes && bytes.count <= metadata.sizeBytes - offset)
        else { throw ServiceError.invalidResponse }
        return PreviewChunk(metadata: metadata, offset: offset, data: bytes)
    }

    /// Reads one chunk at a time, waiting for the consumer before issuing the next request.
    @discardableResult
    public func streamFilePreview(
        previewID: String, resourcePath: String,
        receive: (PreviewChunk) async throws -> Void
    ) async throws -> Wire.FilePreviewMetadata {
        let metadata = try await readFilePreviewBytes(
            previewID: previewID, resourcePath: resourcePath, offset: 0, limit: 0
        ).metadata
        var offset: UInt64 = 0
        while offset < metadata.sizeBytes {
            let part = try await readFilePreviewBytes(
                previewID: previewID, resourcePath: resourcePath, offset: offset,
                limit: min(previewReadLimit, metadata.sizeBytes - offset)
            )
            guard part.metadata.sizeBytes == metadata.sizeBytes, part.metadata.name == metadata.name,
                  part.metadata.mimeType == metadata.mimeType else { throw ServiceError.invalidResponse }
            try Task.checkCancellation()
            try await receive(part)
            offset += UInt64(part.data.count)
        }
        try Task.checkCancellation()
        return metadata
    }

    public func filePreviewContent(previewID: String, resourcePath: String) async throws -> Data {
        var data = Data()
        try await streamFilePreview(previewID: previewID, resourcePath: resourcePath) { data.append($0.data) }
        return data
    }
}

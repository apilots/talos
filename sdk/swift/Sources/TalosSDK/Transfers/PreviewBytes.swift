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

extension GatewayClient {
    /// Reads a single byte range from the selected Computer, including a short final range.
    public func previewResource(previewID: String, resourcePath: String, offset: UInt64, limit: UInt64) async throws -> Data {
        try validatePreviewResource(resourcePath, limit: limit)
        guard limit > 0, offset <= UInt64.max - (limit - 1) else { throw ServiceError.invalidRequest }
        let resource = try resourcePath.components(separatedBy: "/").map(Self.component).joined(separator: "/")
        let path = "/v1/file-previews/resources/\(try Self.component(previewID))/\(resource)"
        var request = try http.makeRequest("GET", path, [], nil, [:])
        request.setValue("*/*", forHTTPHeaderField: "Accept")
        request.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
        let end = offset + (limit - 1)
        request.setValue("bytes=\(offset)-\(end)", forHTTPHeaderField: "Range")
        do {
            let (data, response) = try await http.sendProduct(request) { session, req in
                let (bytes, response) = try await session.bytes(for: req)
                defer { bytes.task.cancel() }
                guard let http = response as? HTTPURLResponse, http.statusCode == 206 else {
                    return (Data(), response)
                }
                guard let header = http.value(forHTTPHeaderField: "Content-Range"),
                      let size = header.split(separator: "/").last.flatMap({ UInt64($0) }), size > offset
                else { throw ServiceError.invalidResponse }
                let last = min(end, size - 1)
                guard header == "bytes \(offset)-\(last)/\(size)" else { throw ServiceError.invalidResponse }
                let expected = Int(last - offset + 1)
                var result = Data(capacity: expected)
                for try await byte in bytes {
                    try Task.checkCancellation()
                    guard result.count < expected else { throw ServiceError.invalidResponse }
                    result.append(byte)
                }
                try Task.checkCancellation()
                guard result.count == expected else { throw ServiceError.invalidResponse }
                return (result, response)
            }
            guard (200..<300).contains(response.statusCode) else {
                throw HTTPClient.statusError(response.statusCode, code: nil)
            }
            guard response.statusCode == 206 else { throw ServiceError.invalidResponse }
            return data
        } catch {
            throw HTTPClient.failure(error)
        }
    }
}

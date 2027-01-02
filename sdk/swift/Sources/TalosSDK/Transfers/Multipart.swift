import Foundation
import TalosModels

/// Counts bytes of the entire multipart HTTP body, including metadata and framing.
public typealias UploadProgress = @Sendable (_ sent: Int64, _ total: Int64) -> Void

struct Multipart {
    let boundary = "talos-\(UUID().uuidString)"
    let body: Data

    init(metadata: GatewayValue, bytes: Data) throws {
        guard let filename = metadata["filename"]?.string, !filename.isEmpty else {
            throw ServiceError.invalidRequest
        }
        let json = try JSONEncoder().encode(metadata)
        guard json.count <= 64 * 1024 else { throw ServiceError.invalidRequest }
        // The JSON metadata owns the filename. Keep untrusted text out of part headers.
        var body = Data("--\(boundary)\r\n".utf8)
        body.append(contentsOf: "Content-Disposition: form-data; name=\"metadata\"\r\n".utf8)
        body.append(contentsOf: "Content-Type: application/json\r\n\r\n".utf8)
        body.append(json)
        body.append(contentsOf: "\r\n--\(boundary)\r\n".utf8)
        body.append(contentsOf: "Content-Disposition: form-data; name=\"file\"; filename=\"file\"\r\n".utf8)
        body.append(contentsOf: "Content-Type: application/octet-stream\r\n\r\n".utf8)
        body.append(bytes)
        body.append(contentsOf: "\r\n--\(boundary)--\r\n".utf8)
        self.body = body
    }
}

extension HTTPClient {
    func upload(_ metadata: GatewayValue, bytes: Data, artifact: Bool, progress: UploadProgress? = nil) async throws -> Data {
        try Task.checkCancellation()
        let path = artifact ? "/v1/artifacts" : "/v1/files"
        guard metadata["nodeId"] == nil else { throw ServiceError.invalidRequest }
        if !artifact {
            guard let scope = metadata["scope"] else { throw ServiceError.invalidRequest }
            _ = try scope.fileScopeQuery()
        }
        let form = try Multipart(metadata: metadata, bytes: bytes)
        var request = try makeRequest("POST", path, [], nil, [:])
        request.setValue("multipart/form-data; boundary=\(form.boundary)", forHTTPHeaderField: "Content-Type")
        let observer = progress.map(UploadObserver.init)
        do {
            let (data, response) = try await sendProduct(request, body: form.body) { session, request in
                try await session.upload(for: request, from: form.body, delegate: observer)
            }
            try Task.checkCancellation()
            return try payload(data, response, raw: false)
        } catch {
            throw Self.failure(error)
        }
    }
}

private final class UploadObserver: NSObject, URLSessionTaskDelegate {
    let progress: UploadProgress
    init(_ progress: @escaping UploadProgress) { self.progress = progress }

    func urlSession(
        _ session: URLSession, task: URLSessionTask, didSendBodyData bytesSent: Int64,
        totalBytesSent: Int64, totalBytesExpectedToSend: Int64
    ) {
        progress(totalBytesSent, totalBytesExpectedToSend)
    }

    // A task-specific delegate takes precedence over the session's redirect policy.
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}

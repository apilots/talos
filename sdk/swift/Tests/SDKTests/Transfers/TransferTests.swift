import Foundation
import TalosModels
@testable import TalosSDK
import Testing

private final class TransferProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    private func readJSON() -> GatewayValue? {
        var data = request.httpBody ?? Data()
        if let stream = request.httpBodyStream {
            stream.open()
            defer { stream.close() }
            var buffer = [UInt8](repeating: 0, count: 1024)
            while true {
                let count = stream.read(&buffer, maxLength: buffer.count)
                guard count > 0 else { break }
                data.append(contentsOf: buffer.prefix(count))
            }
        }
        return try? JSONDecoder().decode(GatewayValue.self, from: data)
    }

    override func startLoading() {
        let url = request.url!
        let file = #"""
        {"fileId":"x/y","scope":{"type":"personal"},"originalFilename":"a","mimeType":"text/plain",
        "sizeBytes":3,"tags":[],"metadata":{},"createdAt":0,"updatedAt":1}
        """#
        guard request.value(forHTTPHeaderField: "Authorization") == "Bearer fixture",
              request.value(forHTTPHeaderField: "x-talos-computer") == "mac"
        else { return reject() }
        let payload: String
        let multipart = request.value(forHTTPHeaderField: "Content-Type")?.hasPrefix("multipart/form-data; boundary=")
        switch (request.httpMethod, url.path(percentEncoded: true)) {
        case ("GET", "/v1/files") where url.query == "sessionId=s&attachmentsOnly=true&cursor=a%2Bb&limit=50":
            payload = #"{"data":[],"nextCursor":"uploads"}"#
        case ("GET", "/v1/files") where url.query == "sessionId=s&cursor=a%2Bb&limit=3&scope=project&projectId=p&tag=x&tag=y":
            payload = #"{"data":[],"nextCursor":"n"}"#
        case ("GET", "/v1/artifacts") where url.query == "projectId=p&withoutProject=false&limit=10":
            payload = #"{"data":[],"nextCursor":null}"#
        case ("GET", "/v1/artifacts") where url.query == "fileId=x%2By&limit=1":
            payload = #"{"data":[],"nextCursor":"filtered"}"#
        case ("GET", "/v1/files/x%2Fy/content") where url.query == nil:
            payload = #"{"file":\#(file),"dataBase64":"AP9h"}"#
        case ("GET", "/v1/files/wrong/content"):
            payload = #"{"file":\#(file),"dataBase64":"AP9h"}"#
        case ("POST", "/v1/files") where multipart == true:
            payload = #"{"file":\#(file)}"#
        case ("POST", "/v1/artifacts") where multipart == true:
            payload = #"""
            {"status":"published","clientRequestId":"r","sessionId":"s","artifactId":"a","revision":2,"fileId":"x/y"}
            """#
        case ("POST", "/v1/file-previews"):
            guard let source = readJSON()?["source"],
                  source["nodeId"] == .string("mac") || (source["kind"] == .string("sessionPath") && source["nodeId"] == nil)
            else { return reject() }
            payload = #"""
            {"previewId":"p","entryPath":"folder/a","resourceBaseUrl":null,"expiresAt":500,
             "metadata":{"mimeType":"text/plain","name":"a","sizeBytes":3},"document":null}
            """#
        case ("POST", "/v1/file-previews/close") where readJSON()?["previewId"] == .string("p"):
            payload = #"{"closed":true}"#
        case ("POST", "/v1/file-previews/read"):
            guard let input = readJSON(), let offset = input["offset"]?.nonnegative,
                  let limit = input["limit"]?.nonnegative, let path = input["resourcePath"]?.string,
                  input["previewId"] == .string("p") else { return reject() }
            var size = 3
            var position = offset
            var data = ""
            if limit > 0 {
                guard offset < 3, limit == 3 - offset else { return reject() }
                data = offset == 0 ? "AP8=" : "YQ=="
                switch path {
                case "empty": data = ""
                case "bad": data = "!"
                case "extra": data = "AAAAAA=="
                case "changed": size = 4
                case "shifted": position += 1
                default: break
                }
            }
            payload = #"""
            {"metadata":{"name":"a","mimeType":"text/plain","sizeBytes":\#(size)},
             "offset":\#(position),"dataBase64":"\#(data)"}
            """#
        default: return reject()
        }
        let denied = url.host == "denied.test"
        let body = denied ? #"{"status":"error","error":{"code":"uploadTooLarge"}}"#
            : #"{"status":"success","data":\#(payload)}"#
        let response = HTTPURLResponse(url: url, statusCode: denied ? 413 : 200, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func reject() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }
}

struct TransferTests {
    private func client(_ host: String = "files.test") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [TransferProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://" + host)!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: "u", nodeID: "mac")
    }

    private let bytes = Data([0, 255, 97])

    @Test func listFilters() async throws {
        let service = client()
        let files = try await service.api.fileList(.init(
            cursor: .value("a+b"), limit: .value(3), scope: .value(.project(projectId: "p")),
            sessionId: .value("s"), tags: .value(["x", "y"])
        ))
        #expect(try GatewayValue.encode(files)["nextCursor"] == .string("n"))
        let uploads = try await service.api.sessionAttachments(sessionID: "s", cursor: "a+b")
        #expect(uploads.nextCursor.value == "uploads")
        let artifacts = try await service.api.artifactList(.init(
            limit: .value(10), projectId: .value("p"), sessionId: .null, withoutProject: false
        ))
        #expect(try GatewayValue.encode(artifacts)["nextCursor"] == .null)
        let filtered = try await service.api.artifactList(.init(fileId: .value("x+y"), limit: .value(1)))
        #expect(filtered.nextCursor.value == "filtered")
        await #expect(throws: ServiceError.invalidRequest) {
            try await service.http.transfer("file/list", params: ["scope": .object(["type": .string("project")])])
        }
    }

    @Test func multipartAndDownload() async throws {
        let metadata: GatewayValue = .object(["filename": .string("test\"\r\nInjected: header")])
        let form = try Multipart(metadata: metadata, bytes: bytes)
        let prefix = "--\(form.boundary)\r\nContent-Disposition: form-data; name=\"metadata\"\r\nContent-Type: application/json\r\n\r\n"
        var expected = Data(prefix.utf8)
        expected.append(try JSONEncoder().encode(metadata))
        expected.append(contentsOf: "\r\n--\(form.boundary)\r\nContent-Disposition: form-data; name=\"file\"; filename=\"file\"\r\n".utf8)
        expected.append(contentsOf: "Content-Type: application/octet-stream\r\n\r\n".utf8)
        expected.append(bytes)
        expected.append(contentsOf: "\r\n--\(form.boundary)--\r\n".utf8)
        #expect(expected == form.body)
        let service = client()
        let file = try await service.uploadFile(.init(filename: "a", metadata: [:], scope: .personal, tags: []), data: bytes) { sent, total in
            #expect(sent <= total)
        }
        let result = try await service.api.downloadFile(fileID: file.fileId)
        #expect(result.data == bytes)
        let published = try await service.publishArtifact(
            .init(clientRequestId: "r", filename: "a", target: .talos(sessionId: "s")), data: bytes
        )
        #expect(published.fileId == file.fileId)
        await #expect(throws: ServiceError.invalidResponse) { try await service.api.downloadFile(fileID: "wrong") }
    }

    @Test func transferFailures() async throws {
        await #expect(throws: ServiceError.server(code: "uploadTooLarge")) {
            try await client("denied.test").uploadFile(.init(filename: "a", metadata: [:], scope: .personal, tags: []), data: bytes)
        }
        await #expect(throws: ServiceError.invalidRequest) {
            try await client().uploadFile(.init(filename: "a", metadata: [:], scope: .project(projectId: ""), tags: []), data: bytes)
        }
        await #expect(throws: ServiceError.invalidRequest) {
            try await client().http.transfer("artifact/publish", params: ["request": .object([:]), "dataBase64": .string("!")])
        }
        await #expect(throws: ServiceError.invalidResponse) {
            try await client().publishArtifact(.init(clientRequestId: "r", filename: "a", target: .talos(sessionId: "other")), data: bytes)
        }
    }

    @Test func previewLifecycle() async throws {
        let service = client()
        let preview = try await service.api.filePreviewPrepare(.init(source: .file(fileId: "f")))
        #expect(preview.previewId == "p")
        let content = try await service.api.filePreviewContent(previewID: preview.previewId, resourcePath: preview.entryPath)
        #expect(content == bytes)
        let closed = try await service.api.filePreviewClose(.init(previewId: preview.previewId))
        #expect(closed.closed)
        _ = try await service.api.filePreviewPrepare(.init(source: .sessionPath(path: "/a", sessionId: "s")))
        await #expect(throws: ServiceError.invalidRequest) {
            try await service.api.filePreviewPrepare(.init(source: .file(fileId: "f", nodeId: .value("other"))))
        }
    }

    @Test(arguments: ["empty", "bad", "extra", "changed", "shifted"])
    func previewInvalidResponse(path: String) async {
        await #expect(throws: ServiceError.invalidResponse) {
            try await client().api.filePreviewContent(previewID: "p", resourcePath: path)
        }
    }

    @Test func previewCancellationAndBounds() async {
        let service = client()
        let reader = Task {
            try await service.api.streamFilePreview(previewID: "p", resourcePath: "a") { part in
                #expect(part.offset == 0)
                withUnsafeCurrentTask { $0?.cancel() }
            }
        }
        await #expect(throws: CancellationError.self) { try await reader.value }
        await #expect(throws: ServiceError.invalidRequest) {
            try await service.api.readFilePreviewBytes(previewID: "p", resourcePath: "a", offset: 0, limit: 1048577)
        }
        await #expect(throws: ServiceError.invalidRequest) {
            try await service.api.filePreviewContent(previewID: "p", resourcePath: "../a")
        }
    }
}

private struct TransferRPC: GatewayTransport {
    func call(_ method: String, params: GatewayValue) async throws -> GatewayValue {
        let file = Wire.FileInfo(
            createdAt: 0, fileId: "f", metadata: [:], mimeType: "application/octet-stream",
            originalFilename: "a", scope: .project(projectId: "p"), sizeBytes: 3, tags: [], updatedAt: 1
        )
        switch method {
        case "file/upload":
            #expect(params["dataBase64"] == .string("AP9h"))
            #expect(params["request"]?["scope"]?["projectId"] == .string("p"))
            return try GatewayValue.encode(Wire.FileUploadResponse(file: file))
        case "artifact/publish":
            #expect(params["dataBase64"] == .string("AP9h"))
            #expect(params["request"]?["target"]?["nativeSessionId"] == .string("native"))
            #expect(params["request"]?["target"]?["providerId"] == nil)
            return try GatewayValue.encode(Wire.ArtifactPublishResponse(
                artifactId: "a", clientRequestId: "r", fileId: "f", revision: 1, sessionId: "s", status: .published
            ))
        case "file/content":
            #expect(params["fileId"] == .string("f"))
            return try GatewayValue.encode(Wire.FileContentResponse(dataBase64: "AP9h", file: file))
        case "file/preview/read":
            let limit = params["limit"]?.nonnegative
            #expect(limit == 0 || limit == 1048576)
            return try GatewayValue.encode(Wire.FilePreviewContent(
                dataBase64: limit == 0 ? "" : "AP9h",
                metadata: .init(mimeType: "application/octet-stream", name: "a", sizeBytes: 1048577),
                offset: 0
            ))
        default: throw GatewayTransportError.unsupported(method)
        }
    }
}

extension TransferTests {
    @Test func rpcBytesAndBackpressure() async throws {
        let api = GatewayAPI(transport: TransferRPC())
        let file = try await api.uploadFile(
            .init(filename: "a", metadata: [:], scope: .project(projectId: "p"), tags: []), data: bytes
        )
        let publication = try await api.publishArtifact(
            .init(clientRequestId: "r", filename: "a", target: .acp(nativeSessionId: "native")), data: bytes
        )
        #expect(file.fileId == publication.fileId)
        let download = try await api.downloadFile(fileID: file.fileId)
        #expect(download.data == bytes)
        await #expect(throws: ServiceError.unavailable) {
            try await api.streamFilePreview(previewID: "p", resourcePath: "a") { part in
                #expect(part.data == bytes)
                throw ServiceError.unavailable
            }
        }
    }
}

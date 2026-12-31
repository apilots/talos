import Foundation
import TalosModels

extension HTTPClient {
    func transfer(_ method: String, params: [String: GatewayValue]) async throws -> GatewayValue {
        try Task.checkCancellation()
        let data: Data
        switch method {
        case "file/list", "artifact/list":
            let files = method == "file/list"
            let query = try Self.listQuery(params, files: files)
            data = try await request("GET", files ? "/v1/files" : "/v1/artifacts", query: query)
        case "file/upload", "artifact/publish":
            guard let metadata = params["request"], let base64 = params["dataBase64"]?.string,
                  let bytes = Data(base64Encoded: base64) else { throw ServiceError.invalidRequest }
            data = try await upload(metadata, bytes: bytes, artifact: method == "artifact/publish")
        case "file/content":
            guard let id = params["fileId"]?.string else { throw ServiceError.invalidRequest }
            data = try await request("GET", "/v1/files/\(try GatewayClient.component(id))/content")
        case "file/preview/prepare":
            guard case .object(var source) = params["source"] else { throw ServiceError.invalidRequest }
            switch source["kind"]?.string {
            case "file":
                if let nodeID {
                    guard source["nodeId"] == nil || source["nodeId"] == .null || source["nodeId"] == .string(nodeID) else {
                        throw ServiceError.invalidRequest
                    }
                    source["nodeId"] = .string(nodeID)
                }
            case "sessionPath":
                guard source["nodeId"] == nil else { throw ServiceError.invalidRequest }
            default: throw ServiceError.invalidRequest
            }
            data = try await request("POST", "/v1/file-previews", body: JSONEncoder().encode(["source": source]))
        case "file/preview/read", "file/preview/close":
            if method == "file/preview/read" {
                guard let limit = params["limit"]?.nonnegative, params["offset"]?.nonnegative != nil,
                      let path = params["resourcePath"]?.string else { throw ServiceError.invalidRequest }
                try validatePreviewResource(path, limit: limit)
            }
            let path = method == "file/preview/read" ? "/v1/file-previews/read" : "/v1/file-previews/close"
            data = try await request("POST", path, body: JSONEncoder().encode(params))
        default: throw ServiceError.invalidRequest
        }
        guard let value = try? JSONDecoder().decode(GatewayValue.self, from: data) else {
            throw ServiceError.invalidResponse
        }
        return value
    }

    private static func listQuery(_ params: [String: GatewayValue], files: Bool) throws -> [URLQueryItem] {
        var query: [URLQueryItem] = []
        let fields = files ? ["sessionId", "attachmentsOnly", "cursor", "limit"]
            : ["sessionId", "fileId", "projectId", "withoutProject", "cursor", "limit"]
        let filters = params.filter { $0.value != .null }
        guard Set(filters.keys).isSubset(of: fields + (files ? ["scope", "tags"] : [])) else {
            throw ServiceError.invalidRequest
        }
        for key in fields {
            guard let value = filters[key] else { continue }
            let text: String
            switch key {
            case "limit":
                guard let limit = value.nonnegative, limit <= UInt32.max else { throw ServiceError.invalidRequest }
                text = String(limit)
            case "attachmentsOnly", "withoutProject":
                guard case .bool(let flag) = value else { throw ServiceError.invalidRequest }
                text = String(flag)
            default:
                guard let string = value.string else { throw ServiceError.invalidRequest }
                text = string
            }
            query.append(URLQueryItem(name: key, value: text))
        }
        if let scope = filters["scope"] {
            query += try scope.fileScopeQuery()
        }
        if let tags = filters["tags"] {
            guard case .array(let values) = tags else { throw ServiceError.invalidRequest }
            for tag in values {
                guard let text = tag.string else { throw ServiceError.invalidRequest }
                query.append(URLQueryItem(name: "tag", value: text))
            }
        }
        return query
    }
}

let previewReadLimit: UInt64 = 1024 * 1024

extension GatewayValue {
    var nonnegative: UInt64? {
        switch self {
        case .integer(let n): return UInt64(exactly: n)
        case .unsigned(let n): return n
        default: return nil
        }
    }

    func fileScopeQuery() throws -> [URLQueryItem] {
        switch self["type"]?.string {
        case "personal" where self["projectId"] == nil:
            return [URLQueryItem(name: "scope", value: "personal")]
        case "project":
            guard let id = self["projectId"]?.string, !id.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            else { throw ServiceError.invalidRequest }
            return [URLQueryItem(name: "scope", value: "project"), URLQueryItem(name: "projectId", value: id)]
        default: throw ServiceError.invalidRequest
        }
    }
}

import TalosModels
import Foundation

extension GatewayClient {
    public func projects() async throws -> [SessionProject] {
        struct Response: Decodable { let projects: [ProjectRow] }
        let response: Response = try await get(.projectList, query: [nodeQuery])
        var ids = Set<String>()
        return try response.projects.map { row in
            guard ids.insert(row.project_id).inserted else { throw ServiceError.invalidResponse }
            return try row.project(on: nodeID)
        }
    }

    public func validateProjectDirectory(_ path: String) async throws -> String {
        struct Response: Decodable {
            struct Directory: Decodable {
                let path: String
                let readable: Bool
            }
            let directory: Directory
        }
        guard !path.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw ServiceError.invalidRequest
        }
        let response: Response = try await get(.fsDirectoryRead, query: [nodeQuery, URLQueryItem(name: "path", value: path)])
        let directory = response.directory
        guard directory.readable else { throw ServiceError.forbidden }
        guard !directory.path.isEmpty else { throw ServiceError.invalidResponse }
        return directory.path
    }

    public func createProject(name: String, directory: String) async throws -> SessionProject {
        guard !name.isEmpty, !directory.isEmpty else { throw ServiceError.invalidRequest }
        let body = try JSONEncoder().encode(["nodeId": nodeID, "name": name, "directory": directory])
        let response: ProjectResponse = try Self.decode(try await http.request(.projectCreate, body: body))
        let project = try response.project.project(on: nodeID)
        guard project.directory == directory else { throw ServiceError.invalidResponse }
        return project
    }

    public func renameProject(projectID: String, name: String) async throws -> SessionProject {
        guard !name.isEmpty else { throw ServiceError.invalidRequest }
        let route = try GatewayRoute.projectPatch(projectID)
        let body = try JSONEncoder().encode(["name": name])
        let response: ProjectResponse = try Self.decode(try await http.request(route, body: body))
        guard response.project.project_id == projectID else { throw ServiceError.invalidResponse }
        return try response.project.project(on: nodeID)
    }
}

private struct ProjectResponse: Decodable { let project: ProjectRow }

private struct ProjectRow: Decodable {
    struct Status: Decodable { let state: String }
    let nodeId: String
    let project_id: String
    let name: String
    let directory: String
    let session_count: Int
    let status: Status?

    func project(on nodeID: String) throws -> SessionProject {
        guard nodeId == nodeID else { throw ServiceError.forbidden }
        guard !project_id.isEmpty, session_count >= 0 else { throw ServiceError.invalidResponse }
        return SessionProject(id: project_id, name: name, directory: directory, sessionCount: session_count,
                              available: (status?.state ?? "available") == "available")
    }
}

public protocol ProjectServing: Sendable {
    func projects() async throws -> [SessionProject]
    func validateProjectDirectory(_ path: String) async throws -> String
    func createProject(name: String, directory: String) async throws -> SessionProject
    func renameProject(projectID: String, name: String) async throws -> SessionProject
    func list(projectID: String, cursor: String?) async throws -> SessionPage
}

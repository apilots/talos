import TalosModels

extension SessionServing {
    func resolve(_ action: PendingAction, response: ActionResponse) async throws {
        throw ServiceError.invalidRequest
    }

    func session(id: String) async throws -> SessionSummary { throw ServiceError.invalidRequest }
    func prepareAutomation(text: String, mode: AutomationMode?) async throws -> AutomationActivation? {
        throw ServiceError.invalidRequest
    }
    func automation(sessionID: String) async throws -> AutomationSnapshot { throw ServiceError.invalidRequest }
    func automations(scope: AutomationScope, cursor: String?) async throws -> AutomationPage {
        throw ServiceError.invalidRequest
    }
    func executeAutomation(sessionID: String, action: AutomationAction) async throws -> AutomationSnapshot {
        throw ServiceError.invalidRequest
    }
    func validateProjectDirectory(_ path: String) async throws -> String { throw ServiceError.invalidRequest }
    func createProject(name: String, directory: String) async throws -> SessionProject { throw ServiceError.invalidRequest }
    func renameProject(projectID: String, name: String) async throws -> SessionProject { throw ServiceError.invalidRequest }

    func projects() async throws -> [SessionProject] { [] }
    func waitingForInput(sessionID: String) async throws -> Bool {
        throw ServiceError.invalidRequest
    }
    func recent(cursor: String?) async throws -> SessionPage { try await list(cursor: cursor) }
    func list(projectID: String, cursor: String?) async throws -> SessionPage {
        throw ServiceError.invalidRequest
    }

    func subagents(sessionID: String) async throws -> [SessionChild] { [] }
}

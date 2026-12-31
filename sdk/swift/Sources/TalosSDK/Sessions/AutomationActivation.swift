import TalosModels
import Foundation

extension GatewayClient {
    /// The shared command resolver owns slash syntax. Ordinary text never selects a mode implicitly.
    public func prepareAutomation(text: String, mode: AutomationMode?) async throws -> AutomationActivation? {
        guard case .message(let activation) = try await resolveSubmission(text: text, mode: mode) else {
            throw ActivationError.managementCommand
        }
        return activation
    }

    public func resolveSubmission(text: String, mode: AutomationMode?) async throws -> AutomationSubmission {
        var selected = mode
        var prompt = text
        if text.drop(while: \.isWhitespace).first == "/" {
            let body = try JSONEncoder().encode(["text": text])
            let data = try await http.request(.automationResolveCommand, body: body)
            let response: ResolvedCommand = try Self.decode(data)
            if let command = response.command {
                if command.type == "clearGoal" || command.type == "stopLoop" {
                    guard mode == nil else { throw ActivationError.conflictingMode }
                    if command.type == "clearGoal" { return .clearGoal }
                    guard let id = command.loopId, !id.isEmpty else { throw ServiceError.invalidResponse }
                    return .stopLoop(id)
                }
                guard command.type == "activate" else { throw ActivationError.managementCommand }
                guard let name = command.mode, let task = command.prompt else { throw ServiceError.invalidResponse }
                guard selected == nil || selected == name else { throw ActivationError.conflictingMode }
                selected = name
                prompt = task
            }
        }
        guard let selected else { return .message(nil) }
        guard !prompt.allSatisfy(\.isWhitespace) else { throw ServiceError.invalidRequest }
        let catalog: ModeCatalog = try await get(.skillsList, query: [
            nodeQuery, URLQueryItem(name: "include_disabled", value: "false")
        ])
        guard let skill = catalog.data.first(where: {
            $0.name == selected.rawValue && $0.scope == "system" && $0.enabled && $0.read_only
        }), !skill.path.allSatisfy(\.isWhitespace) else { throw ActivationError.missingSystemSkill }
        return .message(AutomationActivation(computerID: nodeID, mode: selected, path: skill.path, prompt: prompt))
    }
}

private struct ModeCatalog: Decodable {
    struct Skill: Decodable {
        let name: String
        let path: String
        let scope: String
        let enabled: Bool
        let read_only: Bool
    }
    let data: [Skill]
}

private struct ResolvedCommand: Decodable {
    struct Command: Decodable {
        let type: String
        let mode: AutomationMode?
        let prompt: String?
        let loopId: String?
    }
    let command: Command?
}

public enum AutomationMode: String, Codable, Sendable {
    case goal, loop
}

/// A resolved System Skill is saved with the pending Turn so retries use the same input.
public struct AutomationActivation: Codable, Equatable, Sendable {
    public let computerID: String
    public let mode: AutomationMode
    public let path: String
    public let prompt: String

    package init(computerID: String, mode: AutomationMode, path: String, prompt: String) {
        self.computerID = computerID
        self.mode = mode
        self.path = path
        self.prompt = prompt
    }
}

public enum ActivationError: Error, Equatable, Sendable {
    case conflictingMode
    case managementCommand
    case missingSystemSkill
}

/// Management commands are resolved by the selected Computer. They must never
/// be submitted as a prompt, an attachment Turn or a queued follow-up.
public enum AutomationSubmission: Sendable, Equatable {
    case message(AutomationActivation?)
    case clearGoal
    case stopLoop(String)
}

public extension SessionServing {
    func resolveSubmission(text: String, mode: AutomationMode?) async throws -> AutomationSubmission {
        .message(try await prepareAutomation(text: text, mode: mode))
    }
}

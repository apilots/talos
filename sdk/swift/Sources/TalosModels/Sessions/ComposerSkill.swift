import Foundation

public struct ComposerSkill: Sendable, Equatable {
    public let name: String
    public let title: String
    public let summary: String
    public let scope: String

    public init(name: String, displayName: String?, summary: String, scope: String) {
        self.name = name
        let title = displayName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        self.title = title.isEmpty ? name : title
        self.summary = summary
        self.scope = scope
    }
}

public protocol ComposerSkillServing: Sendable {
    func suggestSkills(query: String) async throws -> [ComposerSkill]
    func pluginSkills() async throws -> [ComposerSkill]
}

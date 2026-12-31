import TalosModels
import TalosWire

extension GatewayClient: ComposerSkillServing {
    public func suggestSkills(query: String) async throws -> [ComposerSkill] {
        try await workspaceCall {
            let page = try await api.skillsSuggest(.init(limit: .value(8), nodeId: .value(nodeID), query: query))
            return page.data.map {
                ComposerSkill(name: $0.name, displayName: $0.metadata.value?.display_name.value,
                              summary: $0.short_description.value ?? $0.description, scope: $0.scope.rawValue)
            }
        }
    }

    public func pluginSkills() async throws -> [ComposerSkill] {
        try await workspaceCall {
            // Filtering the eight inline suggestions would hide less frequently used plugins.
            let page = try await api.skillsList(.init(include_disabled: false, nodeId: .value(nodeID)))
            if page.data.isEmpty && page.errors?.isEmpty == false { throw ServiceError.unavailable }
            return page.data.filter { $0.enabled && $0.scope == .plugin }.map {
                ComposerSkill(name: $0.name, displayName: $0.metadata.value?.display_name.value,
                              summary: $0.short_description.value ?? $0.description, scope: $0.scope.rawValue)
            }
        }
    }
}

import SessionsFeature
import TalosModels
import TalosSDK

extension GatewayClient: @retroactive ComposerSkillServing {
    public func suggestSkills(query: String) async throws -> [ComposerSkill] {
        try await api.composerSkills(query: query)
    }

    public func pluginSkills() async throws -> [ComposerSkill] {
        try await api.composerPluginSkills()
    }
}

extension GatewayAPI {
    func composerSkills(query: String) async throws -> [ComposerSkill] {
        do {
            let page = try await skillsSuggest(.init(limit: .value(8), query: query))
            return page.data.map {
                ComposerSkill(name: $0.name, displayName: $0.metadata.value?.display_name.value,
                              summary: $0.short_description.value ?? $0.description, scope: $0.scope.rawValue)
            }
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    func composerPluginSkills() async throws -> [ComposerSkill] {
        do {
            // Filtering the eight inline suggestions would hide less frequently used plugins.
            let page = try await skillsList(.init(include_disabled: false))
            if page.data.isEmpty && page.errors?.isEmpty == false { throw ServiceError.unavailable }
            return page.data.filter { $0.enabled && $0.scope == .plugin }.map {
                ComposerSkill(name: $0.name, displayName: $0.metadata.value?.display_name.value,
                              summary: $0.short_description.value ?? $0.description, scope: $0.scope.rawValue)
            }
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }
}

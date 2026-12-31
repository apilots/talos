import Foundation
import TalosModels

struct TeamMemberDraft {
    let original: AgentMember?
    var value: AgentDraft
    private(set) var choices: [SessionModelChoice] = []

    init(_ member: AgentMember?) {
        original = member
        if let member {
            value = AgentDraft(agentID: member.id, name: member.name, description: member.description,
                               enabled: member.enabled, providerKind: member.providerKind,
                               avatar: member.avatar ?? .preset(shape: "orbit", color: "ink"),
                               modelID: member.modelID, effort: member.effort)
        } else {
            value = AgentDraft(name: "")
        }
    }

    mutating func selectProvider(_ provider: String) {
        guard original == nil, provider != value.providerKind else { return }
        value.providerKind = provider
        choices = []
        selectModel(nil)
    }

    mutating func apply(_ catalog: SessionCatalog, provider: String) {
        guard provider == value.providerKind else { return }
        choices = catalog.choices
    }

    var selected: SessionModelChoice? { choices.first { $0.id == value.modelID } }

    mutating func selectModel(_ id: String?) {
        value.modelID = id
        value.effort = selected?.model.defaultEffort
    }

    var trimmedName: String { value.name.trimmingCharacters(in: .whitespacesAndNewlines) }

    var valid: Bool {
        guard (1...256).contains(trimmedName.unicodeScalars.count) else { return false }
        if value.modelID == nil { return value.effort == nil }
        guard let selected else { return false }
        guard let effort = value.effort else { return selected.reset != .required }
        return selected.model.efforts.contains(effort) || selected.model.defaultEffort == effort
    }
}

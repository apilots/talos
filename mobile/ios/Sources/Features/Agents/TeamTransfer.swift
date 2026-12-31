#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct TeamTransfer: View {
    let store: TeamStore
    let team: AgentTeam
    let action: TeamAction
    @Environment(\.dismiss) private var dismiss
    @State private var targetID: String?
    @State private var successorID: String?

    var body: some View {
        NavigationStack {
            Form {
                switch action {
                case .delete(let member):
                    source(member)
                    Text("删除后无法撤销。").foregroundStyle(TalosPalette.muted)
                    Button("删除成员", role: .destructive) {
                        perform { try await store.service.deleteAgent(member) }
                    }
                case .handoff(let member):
                    source(member)
                    successorPicker(member)
                    Button("移交领队") {
                        guard let successor else { return }
                        perform { try await store.service.handoffAgent(member, successor: successor) }
                    }
                    .disabled(successor == nil)
                case .move(let member):
                    source(member)
                    Picker("目标团队", selection: $targetID) {
                        Text("请选择").tag(String?.none)
                        ForEach(store.teams.filter { $0.id != team.id && $0.nodeID == team.nodeID }) { target in
                            Text(verbatim: target.name).tag(Optional(target.id))
                        }
                    }
                    let needsSuccessor = member.isLeader && store.roster(team).count > 1
                    if needsSuccessor { successorPicker(member) }
                    Button("确认移动") {
                        guard let targetID else { return }
                        perform { try await store.service.moveAgent(member, teamID: targetID, successor: successor) }
                    }
                    .disabled(targetID == nil || (needsSuccessor && successor == nil))
                default: EmptyView()
                }
                if let error = store.editFailure { Text(LocalizedStringKey(error)) }
            }
            .disabled(!store.canEdit || store.editFailure != nil)
            .scrollContentBackground(.hidden).background(TalosPalette.panel)
            .navigationTitle("管理成员").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }.disabled(store.saving)
                }
                if store.saving { ToolbarItem(placement: .confirmationAction) { ProgressView() } }
            }
        }
        .interactiveDismissDisabled(store.saving)
        .presentationDetents([.medium, .large])
    }

    private func source(_ member: AgentMember) -> some View {
        Section {
            Label(store.computerName, systemImage: "laptopcomputer")
            Label(team.name, systemImage: "person.3")
            HStack {
                TeamAvatar(member: member, size: 36)
                Text(verbatim: member.name)
            }
        }
    }

    private var successor: AgentMember? { store.roster(team).first { $0.id == successorID } }

    private func successorPicker(_ member: AgentMember) -> some View {
        Picker("新领队", selection: $successorID) {
            Text("请选择").tag(String?.none)
            ForEach(store.roster(team).filter { $0.id != member.id }) { candidate in
                Text(verbatim: candidate.name).tag(Optional(candidate.id))
            }
        }
    }

    private func perform(_ operation: @escaping () async throws -> Void) {
        Task { if await store.save(operation) != nil { dismiss() } }
    }
}
#endif

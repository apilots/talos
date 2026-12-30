#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

enum TeamAction: Identifiable {
    case add, edit(AgentMember), move(AgentMember), handoff(AgentMember), delete(AgentMember)

    var id: String {
        switch self {
        case .add: "add"
        case .edit(let member): "edit:" + member.id
        case .move(let member): "move:" + member.id
        case .handoff(let member): "handoff:" + member.id
        case .delete(let member): "delete:" + member.id
        }
    }
}

@MainActor
package struct TeamDetailView<Destination: View>: View {
    let store: TeamStore
    let team: AgentTeam
    let destination: (AgentTeam, [AgentMember], AgentMember) -> Destination
    @State private var action: TeamAction?

    package init(store: TeamStore, team: AgentTeam,
                 @ViewBuilder destination: @escaping (AgentTeam, [AgentMember], AgentMember) -> Destination) {
        self.store = store
        self.team = team
        self.destination = destination
    }

    package var body: some View {
        let roster = store.roster(team)
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                TeamStatus(store: store, team: team)
                if let leader = roster.first(where: \.isLeader) {
                    section("Leader")
                    row(leader, roster: roster)
                }
                section("团队成员")
                ForEach(roster.filter { !$0.isLeader }) { member in row(member, roster: roster) }
                if roster.isEmpty && !store.loading && store.failure == nil {
                    Text("还没有成员").font(.subheadline).foregroundStyle(TalosPalette.muted)
                        .padding(.vertical, 12)
                }
            }
            .padding(.horizontal, 22)
        }
        .refreshable { await store.load(detail: team) }
        .modifier(TeamLoading(store: store, team: team))
        .buttonStyle(.plain).foregroundStyle(TalosPalette.ink)
        .background(TalosPalette.base.ignoresSafeArea())
        .navigationTitle(Text(verbatim: team.name))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.visible, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 2) {
                    Text(verbatim: team.name).font(.headline)
                    Text(verbatim: store.computerName).font(.caption).foregroundStyle(TalosPalette.muted)
                }.lineLimit(1)
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button { present(.add) } label: { Label("添加成员", systemImage: "plus") }
                    .disabled(!store.canEdit).accessibilityIdentifier("teams.addMember")
            }
        }
        .sheet(item: $action, onDismiss: { Task { await store.load(detail: team) } }) { action in
            Group {
                switch action {
                case .add: TeamMemberEditor(store: store, team: team, member: nil)
                case .edit(let member): TeamMemberEditor(store: store, team: team, member: member)
                default: TeamTransfer(store: store, team: team, action: action)
                }
            }
            .environment(store)
        }
    }

    private func present(_ value: TeamAction) {
        store.beginEditing()
        action = value
    }

    private func section(_ title: LocalizedStringKey) -> some View {
        Text(title).font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
            .padding(.top, 22).padding(.bottom, 6).accessibilityAddTraits(.isHeader)
    }

    private func row(_ member: AgentMember, roster: [AgentMember]) -> some View {
        HStack(spacing: 0) {
            TeamMemberRow(member: member, preview: store.previews[member.id]) {
                destination(team, roster, member).environment(store)
            }
            Menu {
                Button("编辑成员", systemImage: "pencil") { present(.edit(member)) }
                    .accessibilityIdentifier("teams.edit.\(member.id)")
                if member.isLeader && roster.count > 1 {
                    Button("移交领队", systemImage: "person.2") { present(.handoff(member)) }
                }
                if store.teams.contains(where: { $0.id != team.id && $0.nodeID == team.nodeID }) {
                    Button("移动到其他团队", systemImage: "arrow.right") { present(.move(member)) }
                }
                if !member.system && (!member.isLeader || roster.count == 1) {
                    Button("删除成员", systemImage: "trash", role: .destructive) { present(.delete(member)) }
                }
            } label: {
                Image(systemName: "ellipsis").foregroundStyle(TalosPalette.muted)
                    .frame(width: 44, height: 44).contentShape(Rectangle())
            }
            .accessibilityLabel(Text("管理成员")).accessibilityIdentifier("teams.manage.\(member.id)")
            .disabled(!store.canEdit)
        }
    }
}

struct TeamMemberRow<Destination: View>: View {
    let member: AgentMember
    let preview: TeamPreview?
    @ViewBuilder let destination: () -> Destination
    @Environment(\.dynamicTypeSize) private var size

    var body: some View {
        HStack(spacing: 0) {
            TeamAvatar(member: member, size: 50, interactive: true)
            NavigationLink(destination: destination) {
                summary.padding(.leading, 12).padding(.vertical, 8)
                    .frame(minHeight: 74).contentShape(Rectangle())
            }
            .accessibilityIdentifier("teams.member.\(member.id)")
        }
    }

    private var summary: some View {
        VStack(alignment: .leading, spacing: 4) {
            let layout = size.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4))
                : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
            layout {
                Text(verbatim: member.name).font(.body.weight(.medium)).tracking(-0.2)
                    .lineLimit(size.isAccessibilitySize ? nil : 1)
                if !size.isAccessibilitySize && (preview?.pending == true || !member.enabled || !member.available) {
                    Spacer(minLength: 0)
                }
                if member.enabled && member.available && preview?.pending == true {
                    Text("待确认").foregroundStyle(TalosPalette.gold)
                } else if !member.enabled {
                    Text("已停用").foregroundStyle(TalosPalette.muted)
                } else if !member.available {
                    Text("不可用").foregroundStyle(TalosPalette.muted)
                } else if let activity = preview?.activity, activity != .idle {
                    Text(LocalizedStringKey(activity.label)).foregroundStyle(TalosPalette.muted)
                } else if let date = member.lastActivity {
                    Group {
                        if Calendar.current.isDateInToday(date) { Text(date, style: .time) }
                        else { Text(date, format: .dateTime.month().day()) }
                    }
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(TalosPalette.muted)
                    .lineLimit(1).fixedSize(horizontal: true, vertical: false)
                }
            }
            .font(.footnote).frame(minHeight: 24)
            Group {
                if let reply = preview?.reply { Text(verbatim: reply) }
                else if !member.description.isEmpty { Text(verbatim: member.description) }
                else { Text("暂无消息") }
            }
                .font(.footnote).foregroundStyle(TalosPalette.muted)
                .lineLimit(size.isAccessibilitySize ? nil : 1).frame(minHeight: 20)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .multilineTextAlignment(.leading)
    }
}
#endif

#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
package struct TeamListView<Destination: View>: View {
    @State private var store: TeamStore
    @State private var creating = false
    @State private var created: AgentTeam?
    @State private var showingCreated = false
    private let search: String
    private let embedded: Bool
    private let destination: (AgentTeam, [AgentMember], AgentMember) -> Destination

    package init(service: any AgentTeamServing, sessions: any SessionServing, computerName: String,
                 search: String, embedded: Bool = false, isCurrent: @escaping () -> Bool,
                 explain: @escaping (Error, String) -> String,
                 @ViewBuilder destination: @escaping (AgentTeam, [AgentMember], AgentMember) -> Destination) {
        _store = State(initialValue: TeamStore(service: service, sessions: sessions, computerName: computerName,
                                               isCurrent: isCurrent, explain: explain))
        self.search = search.trimmingCharacters(in: .whitespacesAndNewlines)
        self.embedded = embedded
        self.destination = destination
    }

    package var body: some View {
        Group {
            if embedded { rows } else {
                ScrollView { rows.padding(.horizontal, 22).padding(.bottom, 18) }
                    .scrollDismissesKeyboard(.interactively)
                    .refreshable { await store.load() }
            }
        }
        .modifier(TeamLoading(store: store, team: nil))
        .sheet(isPresented: $creating, onDismiss: { showingCreated = created != nil }) {
            TeamCreator(store: store) { team in
                created = team
                creating = false
            }
        }
        .navigationDestination(isPresented: $showingCreated) {
            if let created { TeamDetailView(store: store, team: created, destination: destination) }
        }
    }

    private var rows: some View {
        let teams = store.teams.filter {
            search.isEmpty || $0.name.localizedCaseInsensitiveContains(search) || !store.matches($0, query: search).isEmpty
        }
        return VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("我的团队").font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                Button {
                    created = nil
                    store.beginEditing()
                    creating = true
                } label: {
                    Label("新建团队", systemImage: "plus").font(.subheadline.weight(.medium))
                        .frame(minHeight: 44).contentShape(Rectangle())
                }
                .disabled(!store.canEdit)
                .accessibilityIdentifier("teams.create")
            }
            TeamStatus(store: store, team: nil)
            if teams.isEmpty && !store.loading && store.failure == nil {
                Text(search.isEmpty ? "还没有团队" : "没有找到相关内容")
                    .font(.subheadline).foregroundStyle(TalosPalette.muted).padding(.vertical, 14)
            }
            ForEach(teams) { team in
                let members = store.roster(team)
                NavigationLink {
                    TeamDetailView(store: store, team: team, destination: destination)
                } label: {
                    TeamSummary(team: team, members: members,
                                pending: members.contains {
                                    $0.enabled && $0.available && store.previews[$0.id]?.pending == true
                                })
                }
                .accessibilityIdentifier("teams.team.\(team.id)")
                if !search.isEmpty {
                    ForEach(store.matches(team, query: search)) { member in
                        NavigationLink { destination(team, members, member).environment(store) } label: {
                            TeamMemberRow(member: member, preview: store.previews[member.id])
                        }
                        .accessibilityIdentifier("teams.member.\(member.id)")
                    }
                }
            }
        }
        .buttonStyle(.plain)
        .foregroundStyle(TalosPalette.ink)
    }
}

private struct TeamSummary: View {
    @Environment(\.dynamicTypeSize) private var size
    let team: AgentTeam
    let members: [AgentMember]
    let pending: Bool

    var body: some View {
        let layout = size.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 6))
            : AnyLayout(HStackLayout(spacing: 12))
        let leader = members.first(where: \.isLeader)
        let ordered = members.filter(\.isLeader) + members.filter { !$0.isLeader }
        layout {
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: team.name).font(.body.weight(.medium)).tracking(-0.2)
                Group {
                    if let leader { Text("\(leader.name) 领队 · \(members.count) 位成员") }
                    else { Text("\(members.count) 位成员") }
                }
                .font(.footnote).foregroundStyle(TalosPalette.muted)
                if pending { Text("待确认").font(.footnote).foregroundStyle(TalosPalette.gold) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: -13) {
                ForEach(ordered.prefix(4)) { member in
                    TeamAvatar(member: member, size: 38).shadow(color: TalosPalette.base, radius: 1, x: -2)
                }
            }
            if !size.isAccessibilitySize {
                Image(systemName: "chevron.right").font(.footnote).foregroundStyle(TalosPalette.muted)
            }
        }
        .multilineTextAlignment(.leading)
        .padding(.vertical, 8).frame(minHeight: 90)
        .contentShape(Rectangle())
    }
}

@MainActor
struct TeamLoading: ViewModifier {
    let store: TeamStore
    let team: AgentTeam?
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase

    func body(content: Content) -> some View {
        let connected = ready && phase != .background
        content.environment(store).task(id: connected) {
            store.setReady(connected)
            if connected { await store.load(detail: team) }
        }
        .task(id: ready && phase == .active && store.canPoll(detail: team)) {
            guard ready && phase == .active else { return }
            await store.pollPreviews(detail: team)
        }
    }
}

@MainActor
struct TeamStatus: View {
    let store: TeamStore
    let team: AgentTeam?

    var body: some View {
        if store.loading && (team == nil ? store.teams.isEmpty : store.members[team?.id ?? ""] == nil) {
            ProgressView().frame(maxWidth: .infinity).padding()
        } else if let failure = store.failure {
            Text(LocalizedStringKey(failure)).foregroundStyle(TalosPalette.muted)
            Button("重试") { Task { await store.load(detail: team) } }.frame(minHeight: 44)
                .disabled(!store.ready)
        }
    }
}

@MainActor
private struct TeamCreator: View {
    let store: TeamStore
    let created: (AgentTeam) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var id = UUID().uuidString.lowercased()
    @FocusState private var focused: Bool

    var body: some View {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        NavigationStack {
            Form {
                Section {
                    Label(store.computerName, systemImage: "laptopcomputer").foregroundStyle(TalosPalette.muted)
                    TextField("团队名称", text: $name).focused($focused).accessibilityIdentifier("teams.name")
                } footer: {
                    if title.unicodeScalars.count > 80 { Text("团队名称最多 80 个字符。") }
                }
                .listRowBackground(TalosPalette.light)
                if let error = store.editFailure { Text(LocalizedStringKey(error)) }
            }
            .scrollContentBackground(.hidden).background(TalosPalette.panel)
            .disabled(store.saving)
            .navigationTitle("新建团队").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }.disabled(store.saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("创建") {
                        Task {
                            if let team = await store.save({ try await store.service.createAgentTeam(name: title, teamID: id) }) {
                                created(team)
                            }
                        }
                    }
                    .disabled(!store.canEdit || title.isEmpty || title.unicodeScalars.count > 80)
                    .accessibilityIdentifier("teams.save")
                }
            }
        }
        .interactiveDismissDisabled(store.saving)
        .presentationDetents([.medium, .large])
        .onAppear { focused = true }
    }
}
#endif

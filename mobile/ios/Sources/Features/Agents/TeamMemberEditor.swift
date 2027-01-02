#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct TeamMemberEditor: View {
    let store: TeamStore
    let team: AgentTeam
    let member: AgentMember?
    @Environment(\.dismiss) private var dismiss
    @State private var draft: TeamMemberDraft
    @State private var providers: [AgentProvider] = []
    @State private var choosingAvatar = false
    @State private var uploaded: Data?
    @State private var loading = true
    @State private var failure: String?
    @State private var retry = 0
    @State private var refreshRequested = false
    @State private var verified = false
    @State private var loadedDetail = false

    init(store: TeamStore, team: AgentTeam, member: AgentMember?) {
        self.store = store
        self.team = team
        self.member = member
        _draft = State(initialValue: TeamMemberDraft(member))
    }

    var body: some View {
        let provider = draft.value.providerKind
        NavigationStack {
            Form {
                identity
                configuration
                if loading { ProgressView() }
                if let failure {
                    Text(LocalizedStringKey(failure)).foregroundStyle(TalosPalette.muted)
                    Button("重试") { refreshRequested = true; retry += 1 }
                }
                if let error = store.editFailure { Text(LocalizedStringKey(error)) }
                if !store.ready { Text("电脑已断开连接。") }
            }
            .scrollContentBackground(.hidden).background(TalosPalette.panel)
            .disabled(store.saving)
            .navigationTitle(member == nil ? "添加成员" : "编辑成员")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }.disabled(store.saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if store.saving { ProgressView() }
                    else {
                        Button("保存") { Task { await save() } }
                            .disabled(!canSave)
                            .accessibilityIdentifier("teams.saveMember")
                    }
                }
            }
        }
        .interactiveDismissDisabled(store.saving)
        .scrollDismissesKeyboard(.interactively)
        .task(id: Request(provider: provider, retry: retry, ready: store.ready)) {
            await load(provider: provider)
        }
    }

    private var identity: some View {
        Section {
            Label(store.computerName, systemImage: "laptopcomputer").foregroundStyle(TalosPalette.muted)
            Label(team.name, systemImage: "person.3").foregroundStyle(TalosPalette.muted)
            HStack {
                Button { choosingAvatar = true } label: {
                    TeamAvatar(avatar: draft.value.avatar, size: 48, owner: draft.original, uploaded: uploaded, track: "idle")
                }
                .buttonStyle(.plain)
                .accessibilityLabel("选择头像")
                .accessibilityIdentifier("teams.avatar")
                .sheet(isPresented: $choosingAvatar) {
                    TeamAvatarEditor(store: store, team: team, owner: draft.original, value: draft.value.avatar,
                                     uploaded: uploaded) { avatar, data in
                        draft.value.avatar = avatar
                        uploaded = data
                    }
                }
                TextField("成员名称", text: $draft.value.name)
                    .accessibilityIdentifier("teams.memberName")
            }
            TextField("简介（可选）", text: $draft.value.description, axis: .vertical).lineLimit(1...5)
            if member != nil { Toggle("启用", isOn: $draft.value.enabled) }
        } footer: {
            if draft.trimmedName.unicodeScalars.count > 256 { Text("成员名称最多 256 个字符。") }
        }
        .listRowBackground(TalosPalette.light)
        .disabled(member != nil && !loadedDetail)
    }

    private var configuration: some View {
        Section {
            if let member {
                LabeledContent("Agent Provider") {
                    Text(verbatim: member.providerKind == "kernel" ? "Talos" : member.providerKind)
                }
            } else if !providers.isEmpty {
                Picker("Agent Provider", selection: Binding(get: { draft.value.providerKind },
                                                           set: { draft.selectProvider($0) })) {
                    ForEach(providers) { provider in Text(verbatim: provider.name).tag(provider.id) }
                }
                .accessibilityIdentifier("teams.provider")
            }
            if draft.value.providerKind != "kernel" {
                Button("刷新模型列表") { refreshRequested = true; retry += 1 }
                    .disabled(loading || !store.ready)
            }
            if !draft.choices.isEmpty || draft.value.modelID != nil {
                Picker("模型", selection: Binding(get: { draft.value.modelID }, set: { draft.selectModel($0) })) {
                    Text("默认").tag(String?.none)
                    if let id = draft.value.modelID, draft.selected == nil { Text("不可用").tag(Optional(id)) }
                    ForEach(draft.choices) { choice in
                        Text(verbatim: choice.model.name).tag(Optional(choice.id))
                    }
                }
                .pickerStyle(.navigationLink).accessibilityIdentifier("teams.model")
                if let selected = draft.selected, !selected.model.efforts.isEmpty {
                    Picker("推理强度", selection: $draft.value.effort) {
                        if selected.reset != .required {
                            Text(selected.reset == .inherit ? "默认" : "关").tag(String?.none)
                        }
                        ForEach(selected.model.efforts, id: \.self) { effort in
                            let label = selected.toggle ? talosLocalized("开") : effortName(effort)
                            Text(verbatim: label).tag(Optional(effort))
                        }
                    }
                    .accessibilityIdentifier("teams.effort")
                }
            }
        }
        .listRowBackground(TalosPalette.light)
    }

    private func effortName(_ effort: String) -> String {
        ["low": talosLocalized("低"), "light": talosLocalized("低"), "medium": talosLocalized("中"),
         "high": talosLocalized("高"), "xhigh": talosLocalized("极高"), "max": talosLocalized("最高")][effort] ?? effort
    }

    private struct Request: Equatable {
        let provider: String
        let retry: Int
        let ready: Bool
    }

    private var canSave: Bool {
        store.canEdit && draft.valid && verified && !loading && store.editFailure == nil
            && (member != nil || providers.contains { $0.id == draft.value.providerKind })
    }

    private func load(provider: String) async {
        var current: Bool { store.current && provider == draft.value.providerKind }
        guard current else { return }
        let refresh = refreshRequested
        refreshRequested = false
        loading = true
        verified = false
        failure = nil
        defer { if current { loading = false } }
        do {
            if let member {
                let detail = try await store.service.agentMember(agentID: member.id)
                guard current else { return }
                guard detail.teamID == team.id, detail.nodeID == team.nodeID, detail.id == member.id,
                      detail.userID == member.userID, detail.providerKind == member.providerKind else {
                    failure = "成员已更改，请重新打开。"
                    verified = false
                    return
                }
                if let original = draft.original, loadedDetail {
                    guard original.definitionRevision == detail.definitionRevision,
                          original.metadataRevision == detail.metadataRevision else {
                        failure = "成员已更改，请重新打开。"
                        return
                    }
                } else {
                    draft = TeamMemberDraft(detail)
                    loadedDetail = true
                }
                verified = true
            } else {
                let available = try await store.sessions.providers()
                guard current else { return }
                providers = available
                guard let first = available.first else {
                    failure = "没有可用的 Agent Provider。"
                    verified = false
                    return
                }
                if !available.contains(where: { $0.id == draft.value.providerKind }) {
                    draft.selectProvider(first.id)
                    return
                }
                verified = true
            }
            let catalog: SessionCatalog
            if let member { catalog = try await store.service.agentCatalog(agentID: member.id, refresh: refresh) }
            else { catalog = try await store.service.sessionCatalog(provider: provider, refresh: refresh) }
            guard current else { return }
            draft.apply(catalog, provider: provider)
        } catch {
            guard current else { return }
            if draft.value.modelID != nil || member != nil { verified = false }
            failure = store.explain(error, "暂时无法加载成员设置。")
        }
    }

    private func save() async {
        guard canSave else { return }
        var value = draft.value
        value.name = draft.trimmedName
        let result = await store.save {
            if let original = draft.original {
                return try await store.service.updateAgent(original, draft: value)
            }
            return try await store.service.createAgent(teamID: team.id, draft: value)
        }
        if result != nil { dismiss() }
    }
}
#endif

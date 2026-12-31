#if os(iOS)
import AgentsFeature
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct TeamChatActivity: View {
    let context: TeamChatContext
    let store: ConversationStore
    let delegations: TeamDelegations
    private var progress: TeamProgress { delegations.progress }
    let established: Bool
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase

    var body: some View {
        let observing = ready && established && phase == .active
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                TeamMemberLabel(member: context.member, live: store.primaryActivity(progress))
                Text(verbatim: context.member.description).font(.subheadline).foregroundStyle(.secondary)
                TeamChatDelegations(context: context, delegations: delegations, active: ready && established, store: store)
                NavigationLink { TeamChatWork(context: context) } label: {
                    Label("工作记录", systemImage: "briefcase").frame(minHeight: 44)
                }
                NavigationLink { TeamChatPeers(context: context, store: store, enabled: ready, statuses: progress.members) } label: {
                    Label("联系团队成员", systemImage: "person.2").frame(minHeight: 44)
                }
                Divider()
                let contacts = TeamContact.contacts(store.snapshot?.agentReceipts ?? [], member: context.member.id)
                if contacts.isEmpty { Text("暂时没有协作记录。").font(.footnote).foregroundStyle(.secondary) }
                ForEach(contacts.reversed()) { contact in
                    if let id = store.sessionID {
                        TeamContactLink(context: context, sessionID: id, contact: contact)
                    }
                }
            }.padding(20).frame(maxWidth: .infinity, alignment: .leading)
        }.navigationTitle("协作动态").background(TalosPalette.base)
            .modifier(TeamDelegationObserver(context: context, delegations: delegations,
                                             enabled: established, keepPolling: true))
            // The conversation is suspended under this route. A stop can rewrite an
            // earlier handoff without emitting a new timeline event.
            .task(id: observing ? store.refreshID : nil) {
                if observing { await store.observe(keepListening: true) }
            }
            .onChange(of: progress.items) {
                if observing && store.snapshot?.activeTurnID == nil { store.refreshTeamHistory() }
            }
    }
}

extension TeamChatContext {
    func forwardingMessage(to recipients: [AgentMember], note: String, locale: Locale) -> String {
        let targets = recipients.map { "\($0.name) (\($0.id))" }.joined(separator: ", ")
        return talosLocalized("请转交给 \(targets)：\(note)", locale: locale)
    }
}

@MainActor
struct TeamChatPeers: View {
    let context: TeamChatContext
    let store: ConversationStore
    let enabled: Bool
    let statuses: [String: TeamActivity]
    @State private var selected = Set<String>()
    @State private var direct: String?
    @State private var note = ""
    @State private var forwarding = false
    @State private var failure: String?
    @Environment(\.locale) private var locale
    @Environment(\.dismiss) private var dismiss
    @Environment(\.sessionReady) private var ready

    private var recipients: [AgentMember] { context.peers.filter { selected.contains($0.id) } }
    private var occupied: Bool {
        !store.draft.text.isEmpty || !store.draft.attachments.isEmpty || !store.uploads.items.isEmpty
    }
    private var canForward: Bool {
        enabled && ready && context.member.enabled && context.member.available && !recipients.isEmpty &&
        !note.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !occupied &&
        store.draft.pending == nil && !store.sending && !store.syncing && store.snapshot != nil &&
        store.draftFailure == nil && store.timelineFailure == nil && (!running || store.followUpRoute != nil)
    }
    private var running: Bool { store.snapshot?.activeTurnID != nil }

    var body: some View {
        List {
            if context.peers.isEmpty { Text("暂无其他成员。") }
            ForEach(context.peers) { peer in
                HStack {
                    Button {
                        if !selected.insert(peer.id).inserted { selected.remove(peer.id) }
                    } label: {
                        HStack {
                            Image(systemName: selected.contains(peer.id) ? "checkmark.circle.fill" : "circle")
                            TeamMemberLabel(member: peer, team: statuses[peer.id])
                            Spacer()
                        }.frame(minHeight: 44).contentShape(Rectangle())
                    }.buttonStyle(.plain).disabled(!peer.enabled || !peer.available)
                        .accessibilityIdentifier("team.chat.recipient.\(peer.id)")
                        .accessibilityAddTraits(selected.contains(peer.id) ? .isSelected : [])
                    Button { direct = peer.id } label: {
                        Image(systemName: "message").frame(width: 44, height: 44)
                    }
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("team.chat.peer.\(peer.id)")
                    .accessibilityLabel("与 \(peer.name) 单独对话")
                }
            }
            if !recipients.isEmpty {
                let names = recipients.map(\.name).joined(separator: ", ")
                Section {
                    TextField("写下要转交的内容", text: $note, axis: .vertical).lineLimit(2...6)
                    if occupied { Text("请先处理当前草稿。").font(.footnote) }
                    if let failure { Text(LocalizedStringKey(failure)).font(.footnote).foregroundStyle(.orange) }
                    Button("确认转交") { forwarding = true }.disabled(!canForward)
                        .accessibilityIdentifier("team.chat.forward")
                } header: { Text("请 \(context.member.name) 转交给 \(names)") }
            }
        }
        .navigationTitle("联系团队成员").navigationBarTitleDisplayMode(.inline)
        .disabled(forwarding)
        .overlay { if forwarding { ProgressView() } }
        .task(id: forwarding) {
            guard forwarding else { return }
            defer { forwarding = false }
            do {
                try await context.checkRecipients(recipients)
                guard canForward, ready, !Task.isCancelled else { return }
                store.setText(context.forwardingMessage(to: recipients, note: note, locale: locale))
                store.flush()
                await store.send()
                if !Task.isCancelled { dismiss() }
            } catch {
                guard !Task.isCancelled else { return }
                failure = context.scope.explain(error, fallback: "无法验证成员会话，请重试。")
            }
        }
        .navigationDestination(item: $direct) { id in
            if let peer = context.peers.first(where: { $0.id == id }) {
                TeamChatView(context: context.selecting(peer))
            }
        }
    }
}

@MainActor
struct TeamChatDelegations: View {
    let context: TeamChatContext
    let delegations: TeamDelegations
    private var progress: TeamProgress { delegations.progress }
    private var items: [AgentDelegation] { progress.items }
    let active: Bool
    let store: ConversationStore
    @State private var confirmation: TeamDelegations.Stop?
    var compact = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let failure = delegations.stopFailure { Text(LocalizedStringKey(failure)).font(.footnote).foregroundStyle(.orange) }
            if let failure = delegations.failure { Button(LocalizedStringKey(failure)) { delegations.retry() }.font(.footnote) }
            if compact && (!progress.members.isEmpty || !items.isEmpty) {
                ScrollView(.horizontal) {
                    HStack(spacing: 12) {
                        ForEach(([context.member] + context.peers).filter { progress.members[$0.id] != nil }) { peer in
                            if let status = progress.members[peer.id] {
                                HStack {
                                    TeamAvatar(member: peer, size: 28, team: status)
                                    Text(verbatim: peer.name).lineLimit(1)
                                    Text(LocalizedStringKey(status.label)).foregroundStyle(TalosPalette.muted)
                                }
                            }
                        }
                        ForEach(items) { item in approvals(item) }
                    }.font(.footnote)
                }.scrollIndicators(.hidden).scrollBounceBehavior(.basedOnSize)
            }
            ForEach(compact ? [] : progress.requests(including: store.openRequests)) { request in
                VStack(alignment: .leading, spacing: 8) {
                    if !request.id.isEmpty {
                        HStack {
                            Text(verbatim: requestTitle(request.id)).lineLimit(2)
                            Spacer()
                            Button("停止整个请求", role: .destructive) { confirmation = .request(request.id) }
                                .frame(minHeight: 44).disabled(!active || delegations.cancelling != nil)
                        }.font(.subheadline.weight(.medium))
                    }
                    ForEach(request.branches) { item in
                        Divider()
                        branch(item)
                    }
                }.padding(14).background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 17))
            }
        }
        .confirmationDialog("停止这项任务？", isPresented: Binding(get: { confirmation != nil },
                            set: { if !$0 { confirmation = nil } }), presenting: confirmation) { target in
            Button(role: .destructive) {
                guard active else { return }
                Task {
                    await delegations.cancel(target, in: context, open: store.openRequests)
                    switch target {
                    case .request(let id): store.refreshTeamHistory(requestID: id)
                    case .branch(let item): store.refreshTeamHistory(requestID: item.requestID)
                    }
                }
            } label: {
                if case .request = target { Text("停止整个请求") } else { Text("停止这项任务") }
            }
        } message: { target in
            if case .branch(let item) = target {
                let suffix = item.distinguishingID(in: items).map { " · " + $0 } ?? ""
                Text(verbatim: context.name(item.agentID) + suffix)
            } else if case .request(let id) = target {
                Text(verbatim: requestTitle(id))
            }
        }
    }

    private func requestTitle(_ id: String) -> String {
        guard let snapshot = store.snapshot,
              let receipt = snapshot.agentReceipts.first(where: { $0.requestID == id && $0.kind == "handoff" }) else { return id }
        let question = snapshot.messages.first {
            $0.turnID == receipt.turnID && $0.role == .user && $0.steering == nil && !$0.text.isEmpty
        }
        return question?.text ?? receipt.publicText ?? id
    }

    @ViewBuilder private func branch(_ item: AgentDelegation) -> some View {
        HStack {
            if let owner = context.peers.first(where: { $0.id == item.agentID }) {
                NavigationLink { TeamChatView(context: context.selecting(owner)) } label: {
                    TeamMemberLabel(member: owner, team: progress.members[owner.id])
                }
            } else { Text(verbatim: context.name(item.agentID)) }
            if let suffix = item.distinguishingID(in: items) {
                Text(verbatim: "· " + suffix).font(.caption.monospacedDigit()).foregroundStyle(TalosPalette.muted)
            }
            Spacer()
            Text(!item.waitingSessionIDs.isEmpty ? "待确认" : item.queued ? "排队中" : "执行中")
                .font(.footnote).foregroundStyle(TalosPalette.gold)
        }
        approvals(item)
        Button("停止这项任务", role: .destructive) { confirmation = .branch(item) }
            .font(.footnote).frame(minHeight: 44).disabled(!active || delegations.cancelling != nil)
    }

    private func approvals(_ item: AgentDelegation) -> some View {
        ForEach(item.waitingSessionIDs, id: \.self) { id in
            NavigationLink { DelegatedWork(context: context, sessionID: id) } label: {
                Label("任务详情", systemImage: "checkmark.shield").frame(minHeight: 44)
            }.accessibilityIdentifier("team.chat.approval.\(id)")
        }
    }
}

@MainActor
private struct DelegatedWork: View {
    let context: TeamChatContext
    let sessionID: String
    @Environment(\.sessionReady) private var ready
    @State private var owner: TeamChatContext?
    @State private var failure: String?
    @State private var revision = 0

    var body: some View {
        Group {
            if let owner { TeamChatWorkDetail(context: owner, sessionID: sessionID) }
            else if let failure { Button(LocalizedStringKey(failure)) { revision += 1 } }
            else { ProgressView() }
        }
        .task(id: ready ? revision : nil) {
            guard ready else { return }
            failure = nil
            do { owner = try await context.workOwner(sessionID: sessionID) }
            catch {
                guard !Task.isCancelled else { return }
                failure = context.scope.explain(error, fallback: "无法验证成员会话，请重试。")
            }
        }
    }
}
#endif

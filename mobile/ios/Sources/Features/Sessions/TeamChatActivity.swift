#if os(iOS)
import AgentsFeature
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct TeamChatActivity: View {
    let context: TeamChatContext
    let store: ConversationStore
    @Binding var delegations: [AgentDelegation]
    @Binding var failure: String?
    let established: Bool
    @State private var cancelling: AgentDelegation?
    @Environment(\.sessionReady) private var ready

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                TeamMemberLabel(member: context.member)
                Text(verbatim: context.member.description).font(.subheadline).foregroundStyle(.secondary)
                TeamChatDelegations(context: context, items: $delegations, failure: $failure,
                                    active: ready && established, cancelling: $cancelling)
                NavigationLink { TeamChatWork(context: context) } label: {
                    Label("工作记录", systemImage: "briefcase").frame(minHeight: 44)
                }
                NavigationLink { TeamChatPeers(context: context, store: store, enabled: ready) } label: {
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
                            TeamMemberLabel(member: peer)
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
    @Binding var items: [AgentDelegation]
    @Binding var failure: String?
    let active: Bool
    @State private var revision = 0
    @State private var confirmation: AgentDelegation?
    @Binding var cancelling: AgentDelegation?
    var compact = false
    @Environment(\.sessionReady) private var ready

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let failure { Button(LocalizedStringKey(failure)) { revision += 1 }.font(.footnote) }
            if compact {
                ForEach(items) { item in
                    approvals(item)
                }
            }
            ForEach(compact ? [] : items) { item in
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        if let owner = context.peers.first(where: { $0.id == item.agentID }) {
                            NavigationLink { TeamChatView(context: context.selecting(owner)) } label: {
                                TeamMemberLabel(member: owner)
                            }
                        } else { Text(verbatim: context.name(item.agentID)) }
                        Spacer()
                        Text(!item.waitingSessionIDs.isEmpty ? "待确认" : item.queued ? "排队中" : "执行中")
                            .font(.footnote).foregroundStyle(TalosPalette.gold)
                    }
                    approvals(item)
                    Button("停止这项任务", role: .destructive) { confirmation = item }
                        .font(.footnote).frame(minHeight: 44).disabled(!active || cancelling != nil)
                }.padding(14).background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 17))
            }
        }
        .confirmationDialog("停止这项任务？", isPresented: Binding(get: { confirmation != nil },
                            set: { if !$0 { confirmation = nil } }), presenting: confirmation) { item in
            Button("停止执行", role: .destructive) { cancelling = item }
        }
        .task(id: active && ready ? revision : nil) {
            guard active && ready, let id = context.member.conversationSessionID,
                  let service = context.service else { return }
            repeat {
                do {
                    let result = try await service.agentDelegations(sessionID: id)
                    guard !Task.isCancelled, context.scope.drafts.isCurrent else { return }
                    if cancelling == nil { items = result; failure = nil }
                } catch {
                    guard !Task.isCancelled else { return }
                    failure = context.scope.explain(error, fallback: "无法读取委派任务，请重试。")
                    return
                }
                do { try await Task.sleep(for: .seconds(items.isEmpty ? 8 : 3)) } catch { return }
            } while !Task.isCancelled
        }
        .task(id: cancelling) {
            guard let item = cancelling else { return }
            defer { cancelling = nil }
            guard active, ready, items.contains(item), let service = context.service,
                  let id = context.member.conversationSessionID, context.scope.drafts.isCurrent else { return }
            do {
                let result = try await service.cancelDelegation(sessionID: id, id: item.id)
                guard !Task.isCancelled, context.scope.drafts.isCurrent else { return }
                items = result
                revision += 1
            } catch {
                failure = context.scope.explain(error, fallback: "无法确认是否已停止，请检查任务状态。")
            }
        }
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

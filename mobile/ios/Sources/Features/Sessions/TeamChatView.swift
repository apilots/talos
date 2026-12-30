#if os(iOS)
import AgentsFeature
import ApprovalsFeature
import AutomationFeature
import ExecutionFeature
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct TeamChatView: View {
    let context: TeamChatContext
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    @State private var conversation: ConversationStore?
    @State private var revision = 0
    @State private var failure: String?
    @State private var verified = false
    @State private var established = false

    init(scope: SessionScope, team: AgentTeam, members: [AgentMember], member: AgentMember) {
        self.init(context: TeamChatContext(scope: scope, team: team, members: members, member: member))
    }

    init(context: TeamChatContext) {
        self.context = context
    }

    var body: some View {
        let active = ready && phase != .background
        Group {
            if let failure {
                Button { revision += 1 } label: {
                    Label(LocalizedStringKey(failure), systemImage: "arrow.clockwise")
                }
            } else if let conversation {
                TeamThread(context: context, store: conversation,
                           active: active && verified, established: established)
            } else {
                ProgressView()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(TalosPalette.base.ignoresSafeArea())
        .navigationTitle(Text(verbatim: context.member.name))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.visible, for: .navigationBar)
        .task(id: active ? revision : nil) {
            verified = false
            guard active else { return }
            await load()
        }
        .onDisappear { verified = false }
    }

    private func load() async {
        failure = nil
        guard let id = context.member.conversationSessionID else {
            failure = "此成员没有可用的对话。"
            return
        }
        do {
            let session = try await context.verify(sessionID: id)
            guard !Task.isCancelled, context.scope.drafts.isCurrent else { return }
            let member = context.member
            let reserved = SessionSummary(id: id, title: member.name, lastActivity: member.lastActivity ?? .now,
                                          hasActiveTurn: false, providerKind: member.providerKind)
            let store = conversation ?? ConversationStore(scope: context.scope, session: session ?? reserved, primaryAgentID: member.id)
            established = session != nil
            if !established { store.prepareFirstContact() }
            conversation = store
            verified = true
        } catch {
            guard !Task.isCancelled, context.scope.drafts.isCurrent else { return }
            failure = context.scope.explain(error, fallback: "无法验证成员会话，请重试。")
        }
    }
}

@MainActor
struct TeamThread: View {
    let context: TeamChatContext
    let store: ConversationStore
    let active: Bool
    let established: Bool
    @State private var submission: Task<Void, Never>?
    @State private var stopping: String?
    @State private var mounted = false
    @State private var peers = false
    @State private var activity = false
    @State private var showLibrary = false
    @State private var preferences: SessionPreferences?
    @State private var choosingModel = false
    @State private var preferenceFailure: String?
    @State private var preferenceRetry = 0
    @State private var showWork = false
    @State private var showRoutines = false
    @State private var dock = ActivityDock()
    @State private var delegations = TeamDelegations()
    private var progress: TeamProgress { delegations.progress }
    @State private var preview: FilePreviewTarget?

    private var running: Bool { store.snapshot?.activeTurnID != nil }
    private var hasSession: Bool {
        established || store.submittedText != nil || store.draft.pendingTurnID != nil ||
            running || store.snapshot?.completedTurnIDs.isEmpty == false
    }
    private var connected: Bool { active && hasSession }
    private var writable: Bool { context.member.enabled && context.member.available && active }

    var body: some View {
        Group {
            if mounted {
                thread
            } else {
                ProgressView()
            }
        }
        .task(id: connected && !activity ? store.refreshID : nil) {
            // Start the verified history read before laying out menus and the
            // composer. Refreshes keep the existing transcript and scroll state.
            mounted = true
            if connected && !activity { await store.observe(keepListening: true) }
        }
    }

    private var thread: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 18) {
                Text(verbatim: context.team.name + " · " + store.context)
                    .font(.caption).foregroundStyle(TalosPalette.muted).frame(maxWidth: .infinity)
                if let snapshot = store.snapshot {
                    TeamChatTranscript(context: context, store: store, snapshot: snapshot, preview: $preview)
                }
                if let submitted = store.outgoingText { UserBubble(text: submitted) }
                if let progress = store.replyProgress {
                    ReplyProgressIndicator(progress: progress)
                        .accessibilityIdentifier("team.chat.progress")
                }
                decision
                Color.clear.frame(height: 1).id(TranscriptViewport.end)
            }
            .transcriptTargets()
            .padding(.horizontal, 20).padding(.vertical, 14)
        }
        .modifier(TranscriptViewport(loaded: store.snapshot != nil || store.replyProgress != nil,
                                     outgoing: store.outgoingText,
                                     failed: store.timelineFailure != nil, decision: store.approval.current,
                                     latestTeamReceipt: store.snapshot?.agentReceipts.last))
        .safeAreaInset(edge: .bottom, spacing: 0) {
            ConversationFooter { footer }
        }
        .toolbar {
            ToolbarItem(placement: .principal) {
                HStack(spacing: 0) {
                    TeamAvatar(member: context.member, size: 32, live: store.primaryActivity(progress), interactive: true)
                    Button { activity = true } label: {
                        Text(verbatim: context.member.name).font(.headline).foregroundStyle(TalosPalette.ink)
                            .lineLimit(1).frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
                    }.accessibilityIdentifier("team.chat.activity")
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button("协作动态", systemImage: "waveform.path.ecg") { activity = true }
                    Button("联系团队成员", systemImage: "person.2") { peers = true }
                    Button("模型与推理强度", systemImage: "lock") { choosingModel = true }
                        .disabled(!connected || store.sending)
                    Button("资料库", systemImage: "books.vertical") { showLibrary = true }
                        .accessibilityIdentifier("team.chat.library")
                    Button("工作记录", systemImage: "briefcase") { showWork = true }
                        .accessibilityIdentifier("team.chat.work")
                    Button("例行任务", systemImage: "clock") { showRoutines = true }
                        .accessibilityIdentifier("team.chat.routines")
                    Button("刷新", systemImage: "arrow.clockwise") { reload() }
                } label: {
                    Image(systemName: "ellipsis.circle").accessibilityLabel("更多")
                }.accessibilityIdentifier("team.chat.more")
            }
        }
        .navigationDestination(isPresented: $showLibrary) {
            TeamChatLibrary(context: context, established: hasSession)
        }
        .navigationDestination(isPresented: $showWork) { TeamChatWork(context: context) }
        .navigationDestination(isPresented: $showRoutines) {
            TeamChatRoutines(context: context, established: hasSession)
        }
        .navigationDestination(isPresented: $activity) {
            TeamChatActivity(context: context, store: store, delegations: delegations, established: hasSession)
        }
        .sheet(isPresented: $peers) {
            NavigationStack {
                TeamChatPeers(context: context, store: store, enabled: writable, statuses: progress.members)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("关闭") { peers = false }.accessibilityIdentifier("team.chat.closePeers")
                        }
                    }
            }
        }
        .sheet(isPresented: $choosingModel) {
            if let id = store.sessionID {
                SessionPreferencesView(scope: store.scope, sessionID: id, provider: store.provider,
                                       agentID: context.member.id, locked: !writable || running || store.syncing ||
                                        store.snapshot == nil || store.draft.pending != nil,
                                       reader: store.preferenceReader, initial: preferences,
                                       onModelResult: { store.composerResponse = $0 }, onUpdate: updatePreferences)
            }
        }
        .task(id: active ? preferenceRetry : nil) {
            guard active, let id = store.sessionID,
                  let service = store.scope.service as? any AgentPrimaryServing else { return }
            do {
                let value = try await store.preferenceReader.read(service, sessionID: id, provider: store.provider,
                                                                  agentID: context.member.id)
                guard !Task.isCancelled, store.scope.drafts.isCurrent else { return }
                updatePreferences(value)
            } catch {
                guard !Task.isCancelled, store.scope.drafts.isCurrent else { return }
                store.updateAttachmentKinds([])
                preferenceFailure = store.scope.explain(error, fallback: "无法读取会话设置。")
            }
        }
        .sheet(item: $preview) {
            FilePreviewSheet(scope: store.scope, projectID: store.projectID, target: $0)
        }
        .confirmationDialog("停止这项任务？", isPresented: Binding(get: { stopping != nil },
                            set: { if !$0 { stopping = nil } }), titleVisibility: .visible, presenting: stopping) { target in
            Button("停止执行", role: .destructive) {
                submission = Task {
                    guard active, !Task.isCancelled, store.teamStopTurnID == target else { return }
                    await store.stop()
                }
            }
        }
        .activitySurface()
        .modifier(TeamDelegationObserver(context: context, delegations: delegations,
                                         enabled: connected && !activity, keepPolling: store.outstanding))
        .task(id: connected ? [store.snapshot?.activeTurnID, String(store.refreshID)] : nil) {
            if connected { await store.checkQuietTeamTurn() }
        }
        .task(id: connected ? store.queueKey : nil) {
            if connected { await store.observeQueue() }
        }
        .onChange(of: store.snapshot.map(TeamProgress.Cursor.init)) { previous, _ in
            if connected {
                let live = !store.restoringTeamHistory && store.outgoingText == nil && !store.interrupting
                delegations.progress.transition(from: live ? previous : nil, to: store.snapshot)
            }
        }
        .onChange(of: progress.items) {
            if connected && !activity && !running { store.refreshTeamHistory() }
        }
        .onChange(of: active) {
            if !active {
                submission?.cancel()
                store.flush()
                if !activity { delegations.reset() }
            }
        }
        .onDisappear { submission?.cancel(); store.flush() }
    }

    private func updatePreferences(_ value: SessionPreferences) {
        preferenceFailure = nil
        preferences = value
        store.updateAttachmentKinds(value.selected.attachmentKinds)
    }

    @ViewBuilder private var decision: some View {
        if let action = store.approval.current {
            VStack(alignment: .leading) {
                if store.approval.acknowledged {
                    Text("已提交，等待电脑更新。").font(.footnote)
                } else {
                    if store.approval.error != nil {
                        Text("提交结果未确认，已尝试刷新，请核对后再决定。").font(.footnote).foregroundStyle(.orange)
                    }
                    PendingActionView(action: action, submitting: store.approval.submitting, context: store.context) { response in
                        submission = Task { await store.respond(to: action, with: response) }
                    }
                    .disabled(!active || store.syncing || store.sending || store.timelineFailure != nil || store.interrupting)
                }
            }.id("decision")
        } else if store.snapshot?.waitingForInput == true {
            Text("请在电脑上处理此请求。").font(.footnote)
        }
    }

    private func reload() {
        guard active else { return }
        if store.draftFailure != nil { store.retryDraft() }
        if hasSession { store.refresh() } else { store.prepareFirstContact() }
    }

    private var footer: some View {
        VStack(spacing: 6) {
            TeamChatDelegations(context: context, delegations: delegations, active: connected, store: store, compact: true)
            SteeringFeedback(actions: store.steering)
            if let message = store.timelineFailure ?? store.draftFailure ?? store.actionFailure ?? store.followUpFailure {
                Button { reload() } label: {
                    Label(LocalizedStringKey(message), systemImage: "arrow.clockwise")
                }.font(.footnote)
            } else if store.draft.pending != nil && !store.sending {
                Text("尚未确认送达，请检查连接后重试。").font(.footnote)
            }
            if running || connected {
                HStack {
                    ScrollView(.horizontal) {
                        HStack(spacing: 6) {
                            SessionQueueTray(store: store, ready: connected, writable: writable, dock: dock)
                            if let automation = store.automation {
                                AutomationTray(store: automation, running: running, ready: connected, readOnly: !writable,
                                               revision: store.refreshID, computer: context.scope.computerName, dock: dock)
                            }
                        }
                    }
                    .scrollIndicators(.hidden)
                    .scrollBounceBehavior(.basedOnSize)
                    .fixedSize(horizontal: false, vertical: true)
                }.font(.footnote)
            }
            if !context.member.enabled || !context.member.available {
                Text("此成员暂不可用。").font(.footnote)
            } else {
                if let preferenceFailure {
                    Button { preferenceRetry += 1 } label: {
                        Label(LocalizedStringKey(preferenceFailure), systemImage: "arrow.clockwise")
                    }.font(.footnote)
                }
                if preferences?.effectiveMode == .fullAccess {
                    Label("完全访问已开启，当前会话不受沙箱限制。", systemImage: "exclamationmark.shield")
                        .font(.footnote).foregroundStyle(TalosPalette.gold)
                }
                SessionComposer(store: store, preferences: preferences, choosingModel: $choosingModel,
                                memberName: context.member.name, contactPeers: { peers = true }, established: hasSession,
                                stopAction: store.teamStopTurnID.map { target in { stopping = target } })
                    .disabled(!writable || store.draftFailure != nil || !store.scope.drafts.isCurrent)
            }
        }.padding(.horizontal, 15).padding(.bottom, 8).background(TalosPalette.base)
    }
}

struct TeamMemberLabel: View {
    let member: AgentMember
    var live: TeamActivity?
    var team: TeamActivity?
    var historical = false

    var body: some View {
        HStack(spacing: 7) {
            TeamAvatar(member: member, size: 30, live: live, team: team, historical: historical)
            Text(verbatim: member.name).font(.headline).foregroundStyle(TalosPalette.ink).lineLimit(1)
        }
    }
}
#endif

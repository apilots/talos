#if os(iOS)
import TalosUI
import ExecutionFeature
import SubagentsFeature
import ApprovalsFeature
import AutomationFeature
import TalosModels
import SwiftUI

@MainActor
struct SessionConversationView: View {
    @State private var store: ConversationStore
    private let lastActivity: Date?
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.locale) private var locale
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    @Environment(\.dismiss) private var dismiss
    @Environment(\.showConnectionDetails) private var showConnectionDetails
    @State private var pickingScope = false
    @State private var forkedSession: SessionSummary?
    @State private var newConversation = false
    @State private var previewID: FilePreviewTarget?
    @State private var readingHistory: Task<Void, Never>?
    @State private var dock: ActivityDock
    @State private var navigation: ChildNavigation
    @State private var showingHistory = false
    @State private var showingSwarm = false
    @State private var showingArtifacts = false
    @State private var preferences: SessionPreferences?
    @State private var choosingModel = false
    @State private var viewportHeight: CGFloat = 0
    @State private var submission: Task<Void, Never>?

    init(scope: SessionScope, session: SessionSummary?, project: SessionProject? = nil,
         initialMode: AutomationMode? = nil, dock: ActivityDock? = nil, navigation: ChildNavigation? = nil) {
        _dock = State(initialValue: dock ?? ActivityDock())
        _navigation = State(initialValue: navigation ?? ChildNavigation())
        lastActivity = session?.lastActivity
        _store = State(initialValue: ConversationStore(scope: scope, session: session, project: project, initialMode: initialMode))
    }

    init(store: ConversationStore, lastActivity: Date? = nil) {
        _store = State(initialValue: store)
        self.lastActivity = lastActivity
        _dock = State(initialValue: ActivityDock())
        _navigation = State(initialValue: ChildNavigation())
    }

    private struct SideObservation: Equatable {
        let root: SideRoot?
        let revision: Int
    }

    private struct ObservationKey: Equatable {
        let background: Bool
        let revision: Int
        let provider: String
        let project: String?
        let sideOpen: Bool
    }

    var body: some View {
        @Bindable var navigation = navigation
        @Bindable var sides = store.sides
        let key = ObservationKey(background: !ready || phase == .background, revision: store.refreshID,
                                 provider: store.provider, project: store.projectID, sideOpen: sides.destination != nil)
        VStack(spacing: 0) {
            header
            if store.isSide && store.sessionID == nil && store.outgoingText == nil {
                Text("在这里提问，侧聊内容不会自动发送到主会话。")
                    .font(.subheadline).foregroundStyle(TalosPalette.muted)
                    .multilineTextAlignment(.center).padding(.horizontal, 28)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if store.creating && !store.sending && store.draft.pendingTurnID == nil {
                welcome
            } else {
                transcript
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            // A read-only child has no composer. Even an empty padded footer
            // would paint over the transcript inside the sheet's safe area.
            if store.child == nil || store.timelineFailure != nil {
                ConversationFooter { conversationFooter(visible: !key.background) }
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { viewportHeight = $0 }
        .activitySurface()
        .onChange(of: store.sessionID) { dock.selected = nil; navigation.child = nil }
        .onChange(of: store.sideRoot) { _, root in sides.reset(for: root) }
        .onChange(of: store.snapshot.map(MainStatusCursor.init), initial: true) { _, cursor in
            if !store.isSide, let cursor { sides.observeMain(cursor) }
        }
        .task(id: SideObservation(root: key.background ? nil : store.sideRoot, revision: sides.revision)) {
            if !key.background { await sides.watch(store) }
        }
        .sheet(item: $sides.destination, onDismiss: { sides.revision += 1 }) { destination in
            NavigationStack {
                SessionConversationView(store: destination.store)
                    .padding(.top, 12)
                    .task { await destination.submitInitialQuestion() }
            }
            .presentationDetents([.medium, .large])
            .presentationDragIndicator(.visible)
            .presentationBackground(TalosPalette.base)
        }
        .sheet(item: $navigation.child) { child in
            NavigationStack {
                ChildSessionDestination(scope: store.scope, project: store.project, child: child, navigation: navigation)
            }
            .presentationDetents([.medium, .large])
            .presentationDragIndicator(.visible)
            .presentationBackground(TalosPalette.base)
        }
        .foregroundStyle(TalosPalette.ink)
        .background(TalosPalette.base.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
        .background { if store.child == nil && !store.isSide { SessionBackGesture().allowsHitTesting(false) } }
        .sheet(isPresented: $showingArtifacts) {
            if let id = store.sessionID, let service = store.scope.management as? any SessionArtifactsServing {
                SessionArtifactsSheet(scope: store.scope, sessionID: id, projectID: store.projectID, service: service)
            }
        }
        .sheet(item: $previewID) {
            FilePreviewSheet(scope: store.scope, projectID: store.projectID, target: $0)
        }
        .sheet(isPresented: $pickingScope) {
            ConversationScopePicker(store: store) { next in
                store.leaveDraftIfUnsent()
                store = next
            }
        }
        .navigationDestination(isPresented: Binding(
            get: { forkedSession != nil }, set: { if !$0 { forkedSession = nil } }
        )) {
            if let forkedSession {
                SessionConversationView(scope: store.scope, session: forkedSession, project: store.project)
            }
        }
        .navigationDestination(isPresented: $newConversation) {
            SessionConversationView(scope: store.scope, session: nil, project: store.project)
        }
        .task(id: key.background ? nil : store.queueKey) {
            if !key.background { await store.observeQueue() }
        }
        .sheet(isPresented: $choosingModel) {
            if !store.isSide, let id = store.sessionID {
                SessionPreferencesView(scope: store.scope, sessionID: id, provider: store.provider,
                                       locked: store.snapshot == nil || store.snapshot?.activeTurnID != nil,
                                       reader: store.preferenceReader, initial: preferences,
                                       onModelResult: { store.composerResponse = $0 }) {
                    preferences = $0
                    store.updateAttachmentKinds($0.selected.attachmentKinds)
                }
                .id([id, store.provider])
            } else {
                SessionModelSheet(store: store)
            }
        }
        .task(id: SideObservation(root: key.background ? nil : store.root, revision: store.refreshID)) {
            guard store.isSide, !key.background, let service = store.scope.service as? any SessionPreferencesServing else { return }
            await store.loadSidePreferences(service)
        }
        .task(id: key.background ? nil : store.sessionID) {
            guard store.child == nil, !store.isSide, !key.background, let id = store.sessionID,
                  let service = store.scope.service as? any SessionPreferencesServing else { return }
            let current = try? await store.preferenceReader.read(service, sessionID: id, provider: store.provider)
            if !Task.isCancelled, store.sessionID == id, let current {
                preferences = current
                store.updateAttachmentKinds(current.selected.attachmentKinds)
            }
        }
        .task(id: key) {
            guard !key.background else { store.flush(); return }
            if store.creating { await store.loadCatalog() }
            if !Task.isCancelled { await store.observe(keepListening: key.sideOpen) }
        }
        .onChange(of: key.background) { _, background in
            if background { submission?.cancel(); readingHistory?.cancel() }
        }
        .onDisappear {
            submission?.cancel()
            readingHistory?.cancel()
            store.leaveDraftIfUnsent()
            store.flush()
        }
    }

    private func conversationFooter(visible: Bool) -> some View {
        @Bindable var navigation = navigation
        return VStack(spacing: 8) {
            status
            if store.child == nil, let id = store.sessionID, store.snapshot != nil {
                let running = store.snapshot?.activeTurnID != nil
                ScrollView(.horizontal) {
                    HStack(spacing: 6) {
                        SessionQueueTray(store: store, ready: visible, dock: dock)
                        if !store.isSide {
                            if store.sideRoot != nil, store.sides.available { SideChatTray(store: store, dock: dock) }
                            SubagentTray(service: store.scope.service, sessionID: id,
                                         running: running, ready: visible,
                                         showingHistory: $showingHistory, dock: dock, detail: $navigation.child)
                            if let automation = store.automation {
                                AutomationTray(store: automation, running: running, ready: visible,
                                               readOnly: store.project?.available == false, revision: store.refreshID,
                                               computer: store.scope.computerName, dock: dock)
                            }
                            SwarmTray(service: store.scope.service, sessionID: id, ready: visible,
                                      running: running, readOnly: store.project?.available == false, dock: dock,
                                      showingHistory: $showingSwarm)
                        }
                    }
                    .scrollTargetLayout()
                }
                .scrollIndicators(.hidden)
                .scrollBounceBehavior(.basedOnSize)
                .defaultScrollAnchor(.center)
                .fixedSize(horizontal: false, vertical: true)
                .id(id)
            }
            if store.child == nil {
                if store.sessionID != nil && !store.isSide {
                    SessionWorktreePanel(store: store, ready: visible)
                }
                if store.project?.available == false {
                    Text("项目暂不可用，仅可查看会话。").font(.footnote).foregroundStyle(.secondary)
                } else {
                    pendingRequest
                    if store.isSide, let parent = store.parent, let status = parent.sides.mainStatus.status {
                        MainSideStatusPill(status: status) { parent.sides.returnToMain() }
                    }
                    SessionComposer(store: store, preferences: preferences, choosingModel: $choosingModel)
                }
            }
        }
        .padding(.horizontal, 15)
        .padding(.top, 6)
        .background(TalosPalette.base)
    }

    private var welcome: some View {
        GeometryReader { geometry in
            ScrollView {
                VStack(spacing: 12) {
                    ProviderIcon(id: store.provider, size: 67)
                    Text(verbatim: store.project.map { talosLocalized("在 \($0.name) 中开始") } ?? talosLocalized("有什么可以帮你？"))
                        .font(.title3.weight(.semibold)).tracking(-0.45)
                        .multilineTextAlignment(.center)
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 40)
                .frame(maxWidth: .infinity, minHeight: geometry.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }

    private var displayTitle: String {
        if store.isSide {
            return store.sessionID == nil || store.title.isEmpty ? talosLocalized("侧聊", locale: locale) : store.title
        }
        if let child = store.child { return child.name }
        if store.creating { return talosLocalized("新会话", locale: locale) }
        guard store.title == "Untitled Session" || store.title.isEmpty else { return store.title }
        let prompt = store.snapshot?.messages.first(where: { $0.role == .user })?.text
            .trimmingCharacters(in: .whitespacesAndNewlines)
        if let prompt, !prompt.isEmpty { return prompt }
        return talosLocalized("新会话", locale: locale)
    }

    private var header: some View {
        HStack(spacing: 8) {
            Button { dismiss() } label: {
                Image(systemName: store.child == nil && !store.isSide ? "chevron.left" : "xmark").font(.title3)
                    .frame(width: 44, height: 44)
                    .background(TalosPalette.light, in: Circle())
            }
            .accessibilityLabel(store.child == nil && !store.isSide ? "返回" : "关闭")
            VStack(spacing: 2) {
                Text(verbatim: displayTitle).font(.headline)
                HStack(spacing: 5) {
                    if store.child != nil, store.snapshot?.activeTurnID != nil, store.timelineFailure == nil {
                        ProgressView().controlSize(.mini).accessibilityLabel("运行中")
                    } else if ready {
                        Circle().fill(TalosPalette.green).frame(width: 6, height: 6)
                    }
                    if store.isSide && store.sessionID != nil {
                        Text("侧聊") + Text(verbatim: " · " + store.scope.computerName)
                    } else if store.child != nil {
                        Text("子代理") + Text(verbatim: " · " + store.scope.computerName)
                    } else {
                        Text(verbatim: store.projectID == nil ? store.scope.computerName : store.context)
                    }
                }
                .font(.caption).foregroundStyle(TalosPalette.muted)
            }
            .lineLimit(1)
            .frame(maxWidth: .infinity)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            if store.child == nil && !store.isSide, let id = store.sessionID {
                SessionActionsMenu(store: store, id: id, title: displayTitle,
                                   newChat: { newConversation = true }, deleted: { dismiss() }) {
                    commands
                } label: {
                    moreIcon
                }
                .id(id)
            } else {
                Menu { commands } label: { moreIcon }
                    .accessibilityLabel("更多")
            }
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 17)
        .padding(.bottom, 5)
        .frame(minHeight: 65)
    }

    private var moreIcon: some View {
        Image(systemName: "ellipsis").font(.title3).frame(width: 44, height: 44)
            .background(TalosPalette.light, in: Circle())
    }

    @ViewBuilder private var commands: some View {
        if store.child == nil && !store.isSide {
            if store.creating {
                Button("选择会话范围", systemImage: "folder") { pickingScope = true }
                    .disabled(!ready || !store.canSwitchScope)
            } else {
                Button { showingHistory = true } label: {
                    Label { Text("子代理") } icon: { SessionIcons.subagentMenuIcon(for: colorScheme) }
                }
                .disabled(!ready || store.snapshot == nil)
                if store.scope.service is any SwarmReading {
                    Button("Swarm", systemImage: SessionIcons.swarm) { showingSwarm = true }
                        .disabled(!ready || store.snapshot == nil)
                }
                if store.scope.management is any SessionArtifactsServing {
                    Button("Artifacts", systemImage: "folder") { showingArtifacts = true }
                        .disabled(!ready)
                }
                Divider()
            }
            if store.project?.available != false {
                Button("模型与权限", systemImage: "slider.horizontal.3") {
                    choosingModel = true
                }
                .disabled(!ready || store.sending)
            }
            Button("连接详情", systemImage: "laptopcomputer") {
                showConnectionDetails()
            }
        }
        Button("刷新会话", systemImage: "arrow.clockwise") {
            store.refresh()
        }
        .disabled(!ready || store.syncing || store.sending || store.approval.submitting || store.interrupting)
    }

    private var forkAction: ((String) async throws -> Void)? {
        guard store.canFork, ready, phase != .background, store.child == nil else { return nil }
        return { [source = store] turnID in
            let branch = try await source.fork(at: turnID)
            guard source === store, ready, phase != .background else { throw CancellationError() }
            forkedSession = branch
        }
    }

    private var transcript: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 12) {
                if let snapshot = store.snapshot {
                    if snapshot.olderCursor != nil {
                        if let failure = store.historyFailure {
                            Text(LocalizedStringKey(failure)).font(.footnote)
                        }
                        Button {
                            readingHistory = Task { await store.loadOlder() }
                        } label: {
                            if store.loadingHistory { ProgressView() }
                            else { Text("加载更早的消息") }
                        }
                        .disabled(!ready || store.loadingHistory)
                        .frame(maxWidth: .infinity, minHeight: 44)
                    }
                    if let lastActivity, snapshot.completedTurnIDs.count == 1,
                       snapshot.activeTurnID == nil, store.submittedText == nil {
                        HStack(spacing: 4) {
                            if Calendar.current.isDateInToday(lastActivity) {
                                Text("今天")
                            } else {
                                Text(lastActivity, format: .dateTime.month().day())
                            }
                            Text(lastActivity, format: .verbatim(
                                "\(hour: .twoDigits(clock: .twentyFourHour, hourCycle: .zeroBased)):\(minute: .twoDigits)",
                                timeZone: .current, calendar: .current))
                        }
                        .font(.caption).foregroundStyle(TalosPalette.muted)
                        .accessibilityLabel("最后活动时间")
                        .accessibilityValue(Text(lastActivity, style: .time))
                        .frame(maxWidth: .infinity)
                    }
                    Transcript(snapshot: snapshot, author: store.providerName, providerID: store.provider,
                               paused: store.processPaused, openFile: { previewID = $0 }, fork: forkAction) { message in
                        UserMessageView(message: message, store: store, preview: $previewID)
                    }
                }
                if store.answerForMain != nil {
                    Button("添加到主会话草稿", systemImage: "text.append") { store.appendToMain() }
                        .font(.footnote.weight(.medium)).frame(minHeight: 44)
                        .accessibilityIdentifier("session.side.append")
                }
                if let text = store.outgoingText {
                    UserBubble(text: text, mode: store.submittedMode)
                }
                if let progress = store.replyProgress {
                    ReplyProgressIndicator(progress: progress)
                        .accessibilityIdentifier("session.replyProgress")
                }
                Color.clear.frame(height: 1).id(TranscriptViewport.end)
            }
            .transcriptTargets(side: store.isSide)
            .padding(.horizontal, 20)
            .padding(.vertical, 16)
        }
        .modifier(TranscriptViewport(loaded: store.snapshot != nil || store.replyProgress != nil,
                                     outgoing: store.outgoingText,
                                     failed: store.timelineFailure != nil, followSide: store.isSide,
                                     sidePosition: store.isSide ? Binding(
                                         get: { store.sideReadingPosition },
                                         set: { store.sideReadingPosition = $0 }) : nil))
        .accessibilityIdentifier("session.transcript")
    }

    // Keep requests in reach while the transcript scrolls. Only the form scrolls
    // when a long command, larger text or the keyboard reduces the available space.
    @ViewBuilder private var pendingRequest: some View {
        if let action = store.approval.current, !store.approval.acknowledged {
            ApprovalViewport(limit: max(112, min(viewportHeight * 0.45, viewportHeight - 238))) {
                VStack(alignment: .leading, spacing: 8) {
                    if let failure = store.approval.error {
                        Text(failure == .invalidRequest ? "请求已变化，请重新核对。" : "提交结果未确认，已尝试刷新，请核对后再决定。")
                            .font(.footnote).foregroundStyle(.orange)
                    }
                    PendingActionView(action: action, submitting: store.approval.submitting) { response in
                        guard submission == nil else { return }
                        submission = Task {
                            defer { submission = nil }
                            await store.respond(to: action, with: response)
                        }
                    }
                    .disabled(!ready || store.sending || store.syncing || store.timelineFailure != nil || store.interrupting)
                }
            }
            .id(action)
        }
    }

    @ViewBuilder private var status: some View {
        if let message = store.draftFailure {
            retryLine(message) { store.retryDraft() }
        } else if let message = store.timelineFailure {
            retryLine(message) { store.refresh() }
        } else if let message = store.catalogFailure {
            retryLine(message) { Task { await store.loadCatalog(refresh: true) } }
        } else if let message = store.actionFailure {
            Text(LocalizedStringKey(message)).font(.footnote).foregroundStyle(.secondary)
        } else if store.draft.pending?.followUpTurnID != nil && !store.sending {
            Text("追问送达状态未确认。请核对队列和会话记录，修改后再发送。")
                .font(.footnote).foregroundStyle(.secondary)
        } else if let failure = store.followUpFailure {
            retryLine(failure) { store.refresh() }
        } else if store.draft.failed == true {
            Text("本次执行未能启动。请在电脑端重试，或修改消息后重新发送。").font(.footnote).foregroundStyle(.secondary)
        } else if store.draft.pending != nil && store.draft.pendingTurnID == nil && !store.sending {
            Text("送达状态未确认，重试会沿用原消息。").font(.footnote).foregroundStyle(.secondary)
        }
        SteeringFeedback(actions: store.steering)
        if let message = store.commandReceipt {
            Label(LocalizedStringKey(message), systemImage: "checkmark.circle").font(.footnote)
        }
        if store.child == nil, store.project?.available != false, let snapshot = store.snapshot, snapshot.activeTurnID != nil {
            if snapshot.waitingForInput {
                if store.approval.acknowledged {
                    Label("已提交，等待执行", systemImage: "checkmark.circle").font(.footnote)
                } else if store.approval.current == nil {
                    Text("请在电脑端处理此请求").font(.footnote).foregroundStyle(.orange)
                }
            } else {
                Button {
                    Task { await store.stop() }
                } label: {
                    Label(store.interrupting ? "正在停止" : "停止执行", systemImage: "stop.fill")
                        .padding(.horizontal, 18).frame(minWidth: 128, minHeight: 44)
                        .foregroundStyle(TalosPalette.dim)
                        .background(TalosPalette.light, in: Capsule())
                }
                .disabled(!ready || store.sending || store.interrupting || store.approval.submitting || store.syncing)
                .font(.footnote.weight(.medium))
            }
        }
    }

    private func retryLine(_ message: String, action: @escaping () -> Void) -> some View {
        HStack {
            Text(LocalizedStringKey(message)).foregroundStyle(.secondary)
            Spacer()
            Button("重试", action: action).frame(minWidth: 44, minHeight: 44)
        }.font(.footnote)
    }

}
private struct ApprovalViewport<Content: View>: View {
    let limit: CGFloat
    @ViewBuilder let content: () -> Content
    @State private var height: CGFloat?

    var body: some View {
        ScrollView {
            content()
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .scrollDismissesKeyboard(.interactively)
        .frame(height: min(height ?? limit, limit))
        .accessibilityIdentifier("session.approval")
    }
}
#endif

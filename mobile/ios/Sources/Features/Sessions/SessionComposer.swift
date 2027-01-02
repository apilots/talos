#if os(iOS)
import SwiftUI
import TalosUI
import TalosModels

@MainActor
struct SessionComposer: View {
    let store: ConversationStore
    let preferences: SessionPreferences?
    @Environment(\.locale) private var locale
    @Environment(\.dynamicTypeSize) private var typeSize
    @Binding var choosingModel: Bool
    var memberName: String?
    var contactPeers: (() -> Void)?
    var established = true
    var stopAction: (() -> Void)?
    @State private var showingCamera = false
    @State private var showingPlugins = false
    @State private var isComposing = false
    @State private var confirmingClear = false
    @State private var changingContext = false
    @State private var submission: Task<Void, Never>?
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase

    private var placeholder: LocalizedStringKey {
        if let progress = store.replyProgress, memberName != nil || store.followUpRoute == nil { return LocalizedStringKey(progress.label) }
        if let memberName { return "发消息给 \(memberName)" }
        switch store.draft.mode {
        case .goal: return "描述要达成的目标…"
        case .loop: return "例如，每 30 分钟检查一次 CI…"
        case nil:
            switch store.followUpRoute {
            case .queue: return "排队发送下一条消息…"
            case .steer: return "补充当前任务…"
            case nil: return "发送给 \(store.providerName)…"
            }
        }
    }

    var body: some View {
        VStack(spacing: 6) {
            if store.usesDraftSettings && store.needsAccessConfirmation {
                Button("确认权限模式") { choosingModel = true }
                    .font(.footnote.weight(.medium)).foregroundStyle(TalosPalette.gold)
                    .frame(minHeight: 44)
            }
            if let response = store.snapshot?.runningCompaction ?? store.composerResponse {
                ComposerResponseView(response: response, model: modelLabel, store: store)
                    .task(id: choosingModel ? nil : response) {
                        guard !choosingModel, let delay = response.dismissalDelay else { return }
                        do {
                            try await Task.sleep(for: delay)
                            if store.composerResponse == response { store.composerResponse = nil }
                        } catch {}
                    }
            }
            input.disabled(changingContext)
        }
        .disabled(!ready || phase == .background)
        .alert("清除当前会话？", isPresented: $confirmingClear) {
            Button("取消", role: .cancel) {}
            Button("清除会话", role: .destructive) { changeContext(.clear) }
        } message: {
            Text("此操作会清除当前上下文并重置 Token 计数，且无法撤销。未发送的草稿和附件会保留。")
        }
        .onDisappear {
            guard !showingCamera else { return }
            submission?.cancel()
            store.uploads.cancelAll()
        }
        .onChange(of: ready && phase != .background) { _, active in if !active { submission?.cancel() } }
    }

    private var input: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !store.draft.attachments.isEmpty {
                SessionAttachmentChips(files: store.draft.attachments) { store.removeAttachment($0) }
                    .disabled(store.sending)
                if !store.attachmentsCompatible {
                    Text("当前模型不支持这些附件，请切换模型或移除附件。")
                        .font(.footnote).foregroundStyle(TalosPalette.gold)
                }
            }
            AttachmentProgressRows(store: store)
            ComposerInput(store: store, placeholder: placeholder, member: memberName != nil,
                          established: established,
                          hasModels: idle && established && !(preferences?.models.isEmpty ?? store.models.isEmpty),
                          hasSessionCommands: canManageContext, choosingModel: $choosingModel,
                          showingPlugins: $showingPlugins, isComposing: $isComposing,
                          onSubmit: submit, onCommand: handle)
                .disabled(store.sending)
            HStack(spacing: 4) {
                if memberName == nil || !store.attachmentKinds.isEmpty || store.scope.service is any ComposerSkillServing {
                    SessionAttachmentButton(store: store, showingCamera: $showingCamera,
                                            showPlugins: store.scope.service is any ComposerSkillServing
                                                ? { showingPlugins = true } : nil)
                        .disabled(isComposing)
                        .disabled(memberName != nil && store.snapshot?.activeTurnID != nil)
                }
                Button { choosingModel = true } label: {
                    HStack(spacing: 5) {
                        ProviderIcon(id: store.provider, size: 17)
                        Text(verbatim: modelLabel)
                            .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                            .minimumScaleFactor(0.85).truncationMode(.middle)
                        if store.creating && store.catalogLoading && !store.sending {
                            ProgressView().controlSize(.mini)
                        } else {
                            Image(systemName: "chevron.down").font(.caption2)
                        }
                    }.frame(minHeight: 44)
                }
                .disabled(store.sending || !established || (store.isSide && !idle))
                .accessibilityLabel("Agent Provider 和模型，\(store.providerName)，\(modelLabel)")
                .accessibilityIdentifier("session.model")
                if store.creating, store.projectID != nil, memberName == nil {
                    SessionGitSettings(store: store)
                }
                if let mode = store.draft.mode {
                    draftModeButton(mode)
                }
                Spacer(minLength: 0)
                if let contactPeers {
                    Button(action: contactPeers) {
                        Image(systemName: "person.2").font(.body).frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("联系团队成员").accessibilityIdentifier("team.chat.peers")
                } else if let mode = store.usesDraftSettings ? store.draftPermissionMode : preferences?.effectiveMode {
                    Button { choosingModel = true } label: {
                        HStack(spacing: 4) {
                            Image(systemName: mode.symbol).font(.body)
                            if mode == .fullAccess && store.draft.mode == nil && !(store.creating && store.projectID != nil) { Text(mode.title).font(.caption) }
                        }
                        .foregroundStyle(mode == .fullAccess ? TalosPalette.gold : TalosPalette.dim)
                        .frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel(mode.title)
                    .accessibilityIdentifier("session.permissions")
                    .disabled(store.sending || (store.isSide && !idle))
                }
                if let stopAction, !store.canSend, !store.sending, !isComposing {
                    stopButton(stopAction)
                } else {
                    sendButton
                }
            }
            .buttonStyle(.plain)
            .foregroundStyle(TalosPalette.dim)
            .font(.subheadline.weight(.medium))
        }
        .padding(.horizontal, 10)
        .padding(.top, 14)
        .padding(.bottom, 8)
        .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 26))
        .overlay(RoundedRectangle(cornerRadius: 26).strokeBorder(TalosPalette.line, lineWidth: 1))
    }

    // A draft mode changes only the next submission. Live task pills belong to the Session.
    private func draftModeButton(_ mode: AutomationMode) -> some View {
        let tint = mode == .goal ? TalosPalette.gold : TalosPalette.blue
        return Button { store.selectMode(nil) } label: {
            Image(systemName: mode == .goal ? SessionIcons.goal : SessionIcons.loop)
                .font(.body.weight(.medium))
                .foregroundStyle(tint)
                .frame(width: 31, height: 31)
                .background(tint.opacity(0.12), in: Circle())
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .disabled(store.sending)
        .accessibilityLabel(mode == .goal ? Text("Goal · 持续推进目标") : Text("Loop · 循环执行"))
        .accessibilityHint("取消任务模式")
        .accessibilityIdentifier("session.draftMode")
    }

    private var idle: Bool { !store.sending && store.snapshot?.activeTurnID == nil && !changingContext }

    private var canManageContext: Bool {
        idle && !store.isSide && memberName == nil && store.sessionID != nil && store.snapshot != nil &&
            store.scope.management is any SessionContextManaging
    }

    private func submit() {
        guard !isComposing, store.canSend, !changingContext else { return }
        store.composerResponse = nil
        submission = Task { await store.send() }
    }

    private func handle(_ command: ComposerCommand) {
        guard canManageContext else { return }
        switch command {
        case .status: store.composerResponse = .status
        case .clear:
            store.composerResponse = nil
            confirmingClear = true
        case .compact: changeContext(.compact)
        case .model, .goal, .loop, .side: break // Handled by ComposerInput.
        }
    }

    private func changeContext(_ action: SessionContextAction) {
        guard canManageContext, let id = store.sessionID,
              let manager = store.scope.management as? any SessionContextManaging else { return }
        changingContext = true
        store.composerResponse = action == .compact ? .compacting("preparing") : .clearing
        submission = Task {
            defer { changingContext = false }
            await store.changeContext(action, sessionID: id, manager: manager)
        }
    }

    private var sendLabel: LocalizedStringKey {
        if ConversationStore.sideQuestion(store.draft.text) != nil { return "开始侧聊" }
        if store.draft.pending != nil { return "重试发送" }
        switch store.followUpRoute {
        case .queue: return "排队发送"
        case .steer: return "引导当前任务"
        case nil: return "发送"
        }
    }

    private func stopButton(_ stop: @escaping () -> Void) -> some View {
        let busy = store.interrupting
        return Button(action: stop) {
            ZStack {
                Circle().fill(TalosPalette.blue).frame(width: 38, height: 38)
                if busy {
                    ProgressView().tint(TalosPalette.base).controlSize(.small)
                } else {
                    RoundedRectangle(cornerRadius: 3).fill(TalosPalette.base).frame(width: 14, height: 14)
                }
            }.frame(width: 44, height: 44).contentShape(Circle())
        }
        .accessibilityLabel(busy ? Text("正在停止") : Text("停止执行"))
        .accessibilityIdentifier("team.chat.stop")
        .disabled(busy || store.syncing || store.approval.submitting)
    }

    private var sendButton: some View {
        Button(action: submit) {
            Group {
                if store.sending {
                    ProgressView().tint(Color.primary)
                } else {
                    Image(systemName: store.followUpRoute == .queue && ConversationStore.sideQuestion(store.draft.text) == nil ? SessionIcons.queue :
                          store.draft.pending == nil ? "arrow.up" : "arrow.clockwise")
                        .font(.headline.bold())
                        .foregroundStyle(store.canSend ? TalosPalette.base : TalosPalette.muted)
                        .frame(width: 38, height: 38)
                        .background(store.canSend ? TalosPalette.ink : TalosPalette.raised, in: Circle())
                }
            }.frame(width: 44, height: 44)
        }
        .buttonStyle(.plain)
        .disabled(!store.canSend || isComposing)
        .accessibilityLabel(sendLabel)
        .accessibilityIdentifier(memberName != nil ? "team.chat.send" : (store.isSide ? "session.side.send" : "session.send"))
    }

    private var modelLabel: String {
        if !store.usesDraftSettings {
            guard let preferences else { return store.providerName }
            let name = preferences.selected.name.isEmpty ? talosLocalized("默认", locale: locale) : preferences.selected.name
            return [name, preferences.effort.map(effortLabel)]
                .compactMap { $0 }.joined(separator: " · ")
        }
        if store.catalogLoading && !store.sending {
            return talosLocalized("正在加载模型…", locale: locale)
        }
        if store.isSide, store.draft.model == nil, let model = store.inheritedModel {
            return [model.name, store.inheritedEffort.map(effortLabel)].compactMap { $0 }.joined(separator: " · ")
        }
        guard let model = store.draft.model else {
            return store.provider == "kernel" ? talosLocalized("默认", locale: locale) : talosLocalized("\(store.providerName) · 默认", locale: locale)
        }
        let summary = [model.name, store.draft.effort.map(effortLabel)].compactMap { $0 }.joined(separator: " · ")
        if store.provider == "kernel" || summary.contains(store.providerName) { return summary }
        return "\(store.providerName) · \(summary)"
    }
}
#endif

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
    @State private var submission: Task<Void, Never>?
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase

    private var placeholder: LocalizedStringKey {
        if let memberName { return "发消息给 \(memberName)" }
        switch store.draft.mode {
        case .goal: return "描述要达成的目标…"
        case .loop: return "例如，每 30 分钟检查一次 CI…"
        case nil:
            switch store.followUpRoute {
            case .queue: return "排队发送下一条消息…"
            case .steer: return "补充当前任务…"
            case nil: return "发送给 Talos…"
            }
        }
    }

    var body: some View {
        VStack(spacing: 6) {
            if store.creating && store.needsAccessConfirmation {
                Button("确认权限模式") { choosingModel = true }
                    .font(.footnote.weight(.medium)).foregroundStyle(TalosPalette.gold)
                    .frame(minHeight: 44)
            }
            input
        }
        .disabled(!ready || phase == .background)
        .onDisappear { submission?.cancel(); store.uploads.cancelAll() }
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
            TextField(placeholder, text: Binding(get: { store.draft.text }, set: { store.setText($0) }),
                      prompt: Text(placeholder).foregroundColor(TalosPalette.muted), axis: .vertical)
                .lineLimit(1...5)
                .font(.callout)
                .frame(minHeight: 24)
                .padding(.horizontal, 9)
                .disabled(store.sending)
                .accessibilityIdentifier(memberName == nil ? "session.message" : "team.chat.input")
            HStack(spacing: 4) {
                if memberName == nil || !store.attachmentKinds.isEmpty {
                    SessionAttachmentButton(store: store)
                        .disabled(memberName != nil && store.snapshot?.activeTurnID != nil)
                }
                Button { choosingModel = true } label: {
                    HStack(spacing: 5) {
                        ProviderIcon(id: store.provider, size: 17)
                        Text(verbatim: modelLabel)
                            .lineLimit(typeSize.isAccessibilitySize ? 2 : 1)
                            .minimumScaleFactor(0.85).truncationMode(.middle)
                        Image(systemName: "chevron.down").font(.caption2)
                    }.frame(minHeight: 44)
                }
                .disabled(store.sending || !established)
                .accessibilityLabel("Agent Provider 和模型，\(store.providerName)，\(modelLabel)")
                .accessibilityIdentifier("session.model")
                if let mode = store.draft.mode {
                    draftModeButton(mode)
                }
                Spacer(minLength: 0)
                if let contactPeers {
                    Button(action: contactPeers) {
                        Image(systemName: "person.2").font(.body).frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("联系团队成员").accessibilityIdentifier("team.chat.peers")
                } else if let mode = store.creating ? store.draftPermissionMode : preferences?.effectiveMode {
                    Button { choosingModel = true } label: {
                        HStack(spacing: 4) {
                            Image(systemName: mode.symbol).font(.body)
                            if mode == .fullAccess { Text(mode.title).font(.caption) }
                        }
                        .foregroundStyle(mode == .fullAccess ? TalosPalette.gold : TalosPalette.dim)
                        .frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel(mode.title)
                    .accessibilityIdentifier("session.permissions")
                    .disabled(store.sending)
                }
                sendButton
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

    private var sendLabel: LocalizedStringKey {
        if store.draft.pending != nil { return "重试发送" }
        switch store.followUpRoute {
        case .queue: return "排队发送"
        case .steer: return "引导当前任务"
        case nil: return "发送"
        }
    }

    private var sendButton: some View {
        Button {
            submission = Task { await store.send() }
        } label: {
            Group {
                if store.sending {
                    ProgressView().tint(Color.primary)
                } else {
                    Image(systemName: store.followUpRoute == .queue ? SessionIcons.queue :
                          store.draft.pending == nil ? "arrow.up" : "arrow.clockwise")
                        .font(.headline.bold())
                        .foregroundStyle(store.canSend ? TalosPalette.base : TalosPalette.muted)
                        .frame(width: 38, height: 38)
                        .background(store.canSend ? TalosPalette.ink : TalosPalette.raised, in: Circle())
                }
            }.frame(width: 44, height: 44)
        }
        .buttonStyle(.plain)
        .disabled(!store.canSend)
        .accessibilityLabel(sendLabel)
        .accessibilityIdentifier(memberName == nil ? "session.send" : "team.chat.send")
    }

    private var modelLabel: String {
        if !store.creating {
            guard let preferences else { return store.providerName }
            let name = preferences.selected.name.isEmpty ? talosLocalized("默认", locale: locale) : preferences.selected.name
            return [name, preferences.effort.map(effortLabel)]
                .compactMap { $0 }.joined(separator: " · ")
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

#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct SessionPreferencesView: View {
    let scope: SessionScope
    let sessionID: String
    let provider: String
    let agentID: String?
    let locked: Bool
    let onModelResult: (ComposerResponse) -> Void
    let onUpdate: (SessionPreferences) -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    @State private var showingModels = false
    @State private var current: SessionPreferences?
    @State private var confirmation: SessionPreferenceChange?
    @State private var loading = false
    @State private var failure: String?
    @State private var pending: Task<Void, Never>?
    @State private var reload = 0

    init(scope: SessionScope, sessionID: String, provider: String, agentID: String? = nil, locked: Bool = false,
         onModelResult: @escaping (ComposerResponse) -> Void = { _ in },
         onUpdate: @escaping (SessionPreferences) -> Void = { _ in }) {
        self.scope = scope
        self.sessionID = sessionID
        self.provider = provider
        self.agentID = agentID
        self.locked = locked
        self.onModelResult = onModelResult
        self.onUpdate = onUpdate
    }

    private var available: Bool { ready && scope.drafts.isCurrent && phase == .active }
    private var providerName: String {
        ["kernel": "Talos", "codex": "Codex", "claude": "Claude Code",
         "pi": "Pi", "antigravity": "Antigravity"][provider] ?? provider
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(agentID == nil ? "模型与权限" : "模型与推理强度").font(.title3.weight(.semibold)).accessibilityAddTraits(.isHeader)
                Spacer()
                if pending != nil { ProgressView() }
                Button { dismiss() } label: {
                    Image(systemName: "xmark").frame(width: 44, height: 44)
                        .background(TalosPalette.light, in: Circle())
                }
                .disabled(pending != nil)
                .accessibilityLabel("关闭")
            }
            .padding(.vertical, 12)
            if locked {
                Label("执行期间模型和权限仅供查看，任务结束后可更改。", systemImage: "lock")
                    .font(.footnote).foregroundStyle(TalosPalette.muted)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 12)
            }
            if current?.effectiveMode == .fullAccess {
                Label("完全访问已开启，当前会话不受沙箱限制。", systemImage: "exclamationmark.shield")
                    .font(.subheadline).foregroundStyle(TalosPalette.gold)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 12)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    HStack(spacing: 8) {
                        Text("Agent Provider").foregroundStyle(TalosPalette.muted)
                        Spacer()
                        ProviderIcon(id: provider, size: 23)
                        Text(verbatim: providerName).fontWeight(.medium)
                        Image(systemName: "lock").foregroundStyle(TalosPalette.muted)
                            .accessibilityLabel("创建后无法更换")
                    }
                    .font(.subheadline).padding(.horizontal, 14).frame(minHeight: 54)
                    .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 17))
                    if !available {
                        Text("暂时无法连接电脑。").padding(.vertical)
                    } else if loading {
                        ProgressView().frame(maxWidth: .infinity, minHeight: 80)
                    } else if let failure {
                        Text(LocalizedStringKey(failure)).font(.subheadline).padding(.vertical)
                        Button("重新加载") { reload += 1 }
                            .foregroundStyle(TalosPalette.blue).frame(minHeight: 44)
                    } else if let current {
                        Group {
                            models(current)
                            if agentID == nil { permissions(current) }
                        }
                        .disabled(locked || pending != nil)
                    } else {
                        ProgressView().frame(maxWidth: .infinity, minHeight: 80)
                    }
                }
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        .padding(.horizontal, 23)
        .foregroundStyle(TalosPalette.ink)
        .buttonStyle(.plain)
        .presentationBackground(TalosPalette.panel)
        .presentationCornerRadius(30)
        .presentationDetents([.fraction(0.78), .large])
        .interactiveDismissDisabled(pending != nil)
        .task(id: available ? reload : nil) {
            confirmation = nil
            guard available, pending == nil else { return }
            await refresh()
        }
        .onDisappear { pending?.cancel() }
        .alert("确认更改权限？", isPresented: Binding(get: { confirmation != nil },
            set: { if !$0 { confirmation = nil } }), presenting: confirmation) { change in
            Button("取消", role: .cancel) {}
            Button("确认更改", role: .destructive) { apply(change, confirmed: true) }
        } message: { change in
            if let current {
                let title = current.title.isEmpty ? sessionID : current.title
                if change == .permission(.approveForMe) {
                    Text("将在“\(scope.computerName)”的会话“\(title)”中自动批准安全操作，风险命令仍需确认。")
                } else if change == .permission(nil) {
                    Text("会话“\(title)”将跟随“\(scope.computerName)”的默认权限。默认设置可能授予完全访问并解除沙箱限制。")
                } else {
                    Text("允许会话“\(title)”在“\(scope.computerName)”上完全访问？这将解除当前会话的沙箱限制。")
                }
            }
        }
    }

    @ViewBuilder private func models(_ prefs: SessionPreferences) -> some View {
        let selected = prefs.models.first { $0.id == prefs.selected.id }
        ModelDisclosure(selected: prefs.selected.name, expanded: $showingModels, readOnly: locked) { query in
            let matches = prefs.models.filter { $0.model.matches(query) }
            ForEach(matches) { choice in
                let model = choice.model
                let checked = choice.id == selected?.id
                row(Text(verbatim: model.name), detail: Text(verbatim: model.provider), checked: checked) {
                    showingModels = false
                    apply(.model(id: choice.id, effort: model.defaultEffort))
                }
                .disabled(checked || (choice.reset == .required && model.defaultEffort == nil))
            }
            if matches.isEmpty { Text("没有匹配的模型").font(.footnote).padding(.vertical) }
        }
        .padding(.top, 10)
        if let selected, !selected.model.efforts.isEmpty {
            section("推理强度")
            let hasReset = selected.reset != .required
            EffortSelector(count: selected.model.efforts.count + (hasReset ? 1 : 0)) {
                if hasReset {
                    EffortOption(title: selected.reset == .inherit ? Text("默认") : Text("关"), selected: prefs.effort == nil) {
                        apply(.model(id: selected.id, effort: nil))
                    }
                }
                ForEach(selected.model.efforts, id: \.self) { effort in
                    let checked = selected.toggle ? prefs.effort != nil : prefs.effort == effort
                    EffortOption(title: selected.toggle ? Text("开") : Text(verbatim: effortLabel(effort)), selected: checked) {
                        apply(.model(id: selected.id, effort: effort))
                    }
                    .disabled(checked)
                }
            }
        }
    }

    @ViewBuilder private func permissions(_ prefs: SessionPreferences) -> some View {
        if !prefs.permissionModes.isEmpty || prefs.effectiveMode != nil {
            PermissionSectionTitle()
            if let active = prefs.effectiveMode, !prefs.permissionModes.contains(active) {
                PermissionOption(mode: active, selected: true)
            }
            ForEach(prefs.permissionModes, id: \.self) { mode in
                if locked || mode == prefs.effectiveMode {
                    PermissionOption(mode: mode, selected: mode == prefs.effectiveMode)
                } else {
                    Button { apply(.permission(mode)) } label: {
                        PermissionOption(mode: mode, selected: false)
                    }
                }
            }
        }
    }

    private func section(_ text: LocalizedStringKey) -> some View {
        Text(text).font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
            .padding(.top, 22).padding(.bottom, 9).accessibilityAddTraits(.isHeader)
    }

    private func row(_ title: Text, detail: Text? = nil, checked: Bool = false,
                     action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    title.font(.callout.weight(checked ? .semibold : .regular))
                    if let detail { detail.font(.footnote).foregroundStyle(TalosPalette.muted) }
                }
                Spacer()
                if checked { Image(systemName: "checkmark").foregroundStyle(TalosPalette.blue) }
            }
            .multilineTextAlignment(.leading)
            .padding(.vertical, 8).frame(minHeight: 53).contentShape(Rectangle())
            .overlay(alignment: .bottom) { TalosPalette.line.frame(height: 1) }
        }
        .accessibilityAddTraits(checked ? .isSelected : [])
    }

    private func refresh() async {
        failure = nil
        loading = true
        defer { loading = false }
        guard let service = scope.service as? any SessionPreferencesServing else {
            failure = "当前电脑不支持会话设置。"
            return
        }
        do {
            let result: SessionPreferences
            if let agentID {
                guard let primary = service as? any AgentPrimaryServing else { throw ServiceError.unavailable }
                result = try await primary.agentPreferences(sessionID: sessionID, provider: provider, agentID: agentID)
            } else {
                result = try await service.sessionPreferences(sessionID: sessionID, provider: provider)
            }
            guard !Task.isCancelled, available else { return }
            current = result
            onUpdate(result)
        } catch {
            guard !Task.isCancelled, available else { return }
            failure = scope.explain(error, fallback: "无法读取会话设置。")
        }
    }

    private func apply(_ change: SessionPreferenceChange, confirmed: Bool = false) {
        guard !locked, available, pending == nil, failure == nil, let current,
              let service = scope.service as? any SessionPreferencesServing else { return }
        if !confirmed && current.requiresConfirmation(change) {
            confirmation = change
            return
        }
        pending = Task {
            defer { pending = nil }
            do {
                let result = try await service.updateSessionPreferences(change, expected: current,
                                                                        confirmedAccess: confirmed)
                guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                self.current = result
                onUpdate(result)
                if case .model = change { onModelResult(.modelChanged) }
            } catch {
                guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                let message = scope.explain(error, fallback: "未确认设置变更，请重新加载后核对。")
                failure = message
                if case .model = change { onModelResult(.failure(.model, message)) }
            }
        }
    }
}

struct PermissionSectionTitle: View {
    var body: some View {
        Text("权限模式").font(.subheadline.weight(.semibold))
            .foregroundStyle(TalosPalette.ink)
            .padding(.top, 24).padding(.bottom, 8)
            .accessibilityAddTraits(.isHeader)
    }
}

struct PermissionOption: View {
    let mode: SessionPermissionMode
    let selected: Bool
    var needsConfirmation = false

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: mode.symbol)
                .foregroundStyle(selected ? TalosPalette.blue : TalosPalette.muted)
                .frame(width: 22).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Text(mode.title).font(.callout.weight(selected ? .semibold : .regular))
                Text(mode.detail).font(.footnote).foregroundStyle(TalosPalette.muted)
            }
            Spacer(minLength: 0)
            if selected && needsConfirmation {
                Text("待确认").font(.footnote).foregroundStyle(TalosPalette.gold)
            } else if selected {
                Image(systemName: "checkmark").font(.subheadline.bold())
                    .foregroundStyle(TalosPalette.blue).accessibilityHidden(true)
            }
        }
        .multilineTextAlignment(.leading)
        .padding(.horizontal, 14).padding(.vertical, 12)
        .background(selected ? TalosPalette.blue.opacity(0.09) : Color.clear,
                    in: RoundedRectangle(cornerRadius: 16))
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

extension SessionPermissionMode {
    var title: LocalizedStringKey {
        switch self {
        case .askForApproval: "请求审批"
        case .approveForMe: "为我审批"
        case .fullAccess: "完全访问"
        }
    }

    var detail: LocalizedStringKey {
        switch self {
        case .askForApproval: "额外权限由你逐次确认"
        case .approveForMe: "自动允许安全操作，风险命令仍需确认"
        case .fullAccess: "解除当前会话的沙箱限制"
        }
    }

    var symbol: String {
        switch self {
        case .askForApproval: "checkmark.shield"
        case .approveForMe: "sparkles"
        case .fullAccess: "exclamationmark.shield"
        }
    }
}
#endif

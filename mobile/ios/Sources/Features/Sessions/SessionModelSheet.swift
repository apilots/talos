#if os(iOS)
import TalosModels
import SwiftUI
import TalosUI

func effortLabel(_ effort: String) -> String {
    ["low": talosLocalized("低"), "light": talosLocalized("低"), "medium": talosLocalized("中"), "high": talosLocalized("高"), "xhigh": talosLocalized("极高"), "max": talosLocalized("最高")][effort] ?? effort
}

struct EffortSelector<Content: View>: View {
    let count: Int
    @ViewBuilder let content: () -> Content
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let layout = typeSize.isAccessibilitySize || count > 5
            ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
        layout { content() }
            .padding(4)
            .background(TalosPalette.base, in: RoundedRectangle(cornerRadius: 16))
    }
}

struct EffortOption: View {
    let title: Text
    let selected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            title.font(.subheadline.weight(selected ? .semibold : .regular))
                .foregroundStyle(selected ? TalosPalette.ink : TalosPalette.muted)
                .frame(maxWidth: .infinity, minHeight: 44)
                .background(selected ? TalosPalette.raised : Color.clear, in: RoundedRectangle(cornerRadius: 13))
                .contentShape(Rectangle())
        }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// A Computer may advertise dozens of models. Keep effort and access in reach.
struct ModelDisclosure<Content: View>: View {
    let selected: String?
    @Binding var expanded: Bool
    @ViewBuilder let content: (String) -> Content
    @State private var query = ""

    var body: some View {
        Button { expanded.toggle() } label: {
            HStack(spacing: 10) {
                Text("模型").foregroundStyle(TalosPalette.muted)
                Spacer()
                if let selected, !selected.isEmpty {
                    Text(verbatim: selected).lineLimit(1).truncationMode(.middle)
                } else {
                    Text("默认")
                }
                Image(systemName: expanded ? "chevron.up" : "chevron.down")
                    .font(.caption).foregroundStyle(TalosPalette.muted)
            }
            .font(.subheadline).padding(.horizontal, 14)
            .frame(minHeight: 52)
            .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 17))
        }
        .accessibilityIdentifier("session.models")
        if expanded {
            TextField("搜索模型", text: $query)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .padding(.horizontal, 14).frame(minHeight: 44)
                .background(TalosPalette.base, in: Capsule()).padding(.top, 10)
            content(query.trimmingCharacters(in: .whitespacesAndNewlines))
        }
    }
}

extension SessionModel {
    func matches(_ query: String) -> Bool {
        query.isEmpty || name.localizedCaseInsensitiveContains(query)
            || modelID.localizedCaseInsensitiveContains(query) || provider.localizedCaseInsensitiveContains(query)
    }
}

@MainActor
struct SessionModelSheet: View {
    let store: ConversationStore
    @Environment(\.dismiss) private var dismiss
    @State private var showingModels = false
    @State private var showingProviders = false
    @State private var height: CGFloat = 360
    @State private var confirmation: AccessConfirmation?

    private struct AccessConfirmation {
        let provider: String
        let selection: SessionPermissionMode?
        let effective: SessionPermissionMode
    }

    private var canChooseProvider: Bool {
        store.creating && (store.providers.count > 1 || store.providers.first.map { $0.id != store.provider } == true)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text(showingProviders ? "Agent Provider" : "模型与权限")
                        .font(.title3.weight(.semibold))
                        .accessibilityAddTraits(.isHeader)
                    Spacer()
                    Button {
                        if showingProviders { showingProviders = false } else { dismiss() }
                    } label: {
                        Image(systemName: "xmark").font(.callout)
                            .frame(width: 44, height: 44)
                            .background(TalosPalette.light, in: Circle())
                    }
                    .accessibilityLabel(showingProviders ? "返回模型" : "关闭")
                }
                .padding(.bottom, 10)
                if showingProviders {
                    ForEach(store.providers) { provider in
                        choice(provider.name, providerID: provider.id, selected: provider.id == store.provider) {
                            store.selectProvider(provider.id)
                            showingProviders = false
                        }
                    }
                    note("\(store.scope.computerName) · 创建后无法更换")
                } else {
                    if canChooseProvider {
                        Button { showingProviders = true } label: { providerRow }
                    } else {
                        providerRow
                    }
                    models
                    if store.creating && !store.catalogLoading { permissions }
                }
            }
            .padding(.horizontal, 23)
            .padding(.vertical, 14)
            .background {
                GeometryReader { geometry in
                    Color.clear.onChange(of: geometry.size.height, initial: true) { _, value in
                        height = value.rounded(.up)
                    }
                }
            }
        }
        .scrollBounceBehavior(.basedOnSize)
        .buttonStyle(.plain)
        .foregroundStyle(TalosPalette.ink)
        .presentationBackground(TalosPalette.panel)
        .presentationCornerRadius(30)
        .presentationDetents([.height(height), .fraction(0.86)])
        .presentationDragIndicator(.hidden)
        .alert("确认更改权限？", isPresented: Binding(get: { confirmation != nil },
            set: { if !$0 { confirmation = nil } }), presenting: confirmation) { choice in
            Button("取消", role: .cancel) {}
            Button("确认更改", role: .destructive) {
                guard store.provider == choice.provider,
                      (choice.selection ?? store.defaultPermissionMode) == choice.effective else { return }
                store.selectPermission(choice.selection, confirmed: true)
            }
        } message: { choice in
            if choice.effective == .fullAccess {
                Text("允许“\(store.context)”上的新会话（\(store.providerName)）完全访问？这将解除当前会话的沙箱限制。")
            } else {
                Text("在“\(store.context)”上的新会话（\(store.providerName)）中自动批准安全操作，风险命令仍需确认。")
            }
        }
    }

    @ViewBuilder private var permissions: some View {
        if !store.permissionModes.isEmpty || store.defaultPermissionMode != nil || store.draft.permissionMode != nil {
            HStack {
                Text("权限模式").font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
                Spacer()
                if store.draft.permissionMode != nil {
                    Button("跟随电脑") { chooseAccess(nil) }
                        .font(.subheadline).foregroundStyle(TalosPalette.blue)
                        .frame(minHeight: 44)
                }
            }
            .padding(.top, 22).padding(.bottom, 9)
            if let mode = store.draft.permissionMode, !store.permissionModes.contains(mode) {
                note("权限配置已变化，请重新选择。")
            }
            if let mode = store.defaultPermissionMode, !store.permissionModes.contains(mode) {
                note(mode.title)
            }
            ForEach(store.permissionModes, id: \.self) { mode in accessRow(mode) }
        }
    }

    private func chooseAccess(_ mode: SessionPermissionMode?) {
        if store.requiresAccessConfirmation(for: mode), let effective = mode ?? store.defaultPermissionMode {
            confirmation = AccessConfirmation(provider: store.provider, selection: mode, effective: effective)
        } else {
            store.selectPermission(mode)
        }
    }

    private func accessRow(_ mode: SessionPermissionMode) -> some View {
        let selected = store.draftPermissionMode == mode
        return Button { chooseAccess(mode) } label: {
            HStack(spacing: 12) {
                Image(systemName: mode.symbol).frame(width: 23)
                VStack(alignment: .leading, spacing: 3) {
                    Text(mode.title).font(.callout.weight(selected ? .semibold : .regular))
                    Text(mode.detail).font(.footnote).foregroundStyle(TalosPalette.muted)
                }
                Spacer()
                if selected && store.needsAccessConfirmation {
                    Text("待确认").font(.footnote).foregroundStyle(TalosPalette.gold)
                } else if selected {
                    Image(systemName: "checkmark").foregroundStyle(TalosPalette.blue)
                }
            }
            .multilineTextAlignment(.leading)
            .padding(.vertical, 8).frame(minHeight: 53).contentShape(Rectangle())
            .overlay(alignment: .bottom) { TalosPalette.line.frame(height: 1) }
        }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var providerRow: some View {
        HStack(spacing: 8) {
            Text("Agent Provider").foregroundStyle(TalosPalette.muted)
            Spacer(minLength: 0)
            ProviderIcon(id: store.provider, size: 23)
            Text(verbatim: store.providerName).fontWeight(.medium)
            Image(systemName: canChooseProvider ? "chevron.right" : "lock")
                .font(.footnote).foregroundStyle(TalosPalette.muted)
        }
        .font(.subheadline)
        .padding(.horizontal, 14)
        .frame(minHeight: 54)
        .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 17))
        .padding(.bottom, 10)
    }

    @ViewBuilder private var models: some View {
        if store.catalogLoading {
            ProgressView().frame(maxWidth: .infinity, minHeight: 53)
        } else {
            if let error = store.catalogFailure {
                note(LocalizedStringKey(error))
                Button("重新加载") { store.refresh() }
                    .foregroundStyle(TalosPalette.blue).frame(minHeight: 44)
            }
            if !store.models.isEmpty || store.draft.model != nil {
                ModelDisclosure(selected: store.draft.model?.name, expanded: $showingModels) { query in
                    if query.isEmpty {
                        choice(talosLocalized("默认"), selected: store.draft.model == nil) {
                            store.selectModel(nil)
                            showingModels = false
                        }
                    }
                    let matches = store.models.filter { $0.matches(query) }
                    ForEach(matches) { model in
                        choice(model.name, detail: model.provider, selected: store.draft.model?.id == model.id) {
                            store.selectModel(model)
                            showingModels = false
                        }
                    }
                    if matches.isEmpty && !query.isEmpty { note("没有匹配的模型") }
                }
                if let model = store.draft.model, !model.efforts.isEmpty {
                    Text("推理强度").font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
                        .padding(.top, 22).padding(.bottom, 9)
                    EffortSelector(count: model.efforts.count) {
                        ForEach(model.efforts, id: \.self) { effort in
                            EffortOption(title: Text(verbatim: effortLabel(effort)), selected: store.draft.effort == effort) {
                                store.setEffort(effort)
                            }
                        }
                    }
                    note("推理强度越高，回复可能需要更长时间。")
                }
            } else if store.catalogFailure == nil {
                note("使用 Agent Provider 的默认模型。")
            }
        }
    }

    private func note(_ text: LocalizedStringKey) -> some View {
        Text(text).font(.subheadline).foregroundStyle(TalosPalette.muted).padding(.vertical, 14)
    }

    private func choice(_ title: String, detail: String? = nil, providerID: String? = nil,
                        selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                if let providerID { ProviderIcon(id: providerID, size: 28) }
                Text(verbatim: title).font(.callout.weight(selected ? .semibold : .regular))
                if let detail { Text(verbatim: detail).font(.caption).foregroundStyle(TalosPalette.muted) }
                Spacer(minLength: 0)
                if selected { Image(systemName: "checkmark").foregroundStyle(TalosPalette.blue) }
            }
            .multilineTextAlignment(.leading)
            .frame(minHeight: providerID == nil ? 53 : 59)
            .contentShape(Rectangle())
            .overlay(alignment: .bottom) { TalosPalette.line.frame(height: 1) }
        }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
#endif

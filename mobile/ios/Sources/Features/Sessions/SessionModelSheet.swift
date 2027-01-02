import TalosModels

extension SessionModelChoice {
    // A missing override means Off or Default only if the catalog offers a reset.
    // Never highlight the model default in place of a session's actual selection.
    var effortOptions: [String?] {
        (reset == .required ? [] : [nil]) + model.efforts.map(Optional.some)
    }

    func isSelectedEffort(_ option: String?, current: String?) -> Bool {
        if toggle { return (option != nil) == (current != nil) }
        return option == current
    }
}

#if os(iOS)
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
        ViewThatFits(in: .horizontal) {
            if !typeSize.isAccessibilitySize {
                HStack(spacing: 4) { content() }
                if count > 3 {
                    let columns = Array(repeating: GridItem(.flexible(), spacing: 4), count: 3)
                    LazyVGrid(columns: columns, spacing: 4) { content() }
                }
            }
            VStack(spacing: 4) { content() }
        }
        .padding(.horizontal, 4)
        .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 14))
        .accessibilityElement(children: .contain)
    }
}

private struct ModelControlStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        // Locked controls still communicate the current setting.
        configuration.label.opacity(configuration.isPressed ? 0.78 : 1)
    }
}

struct EffortOption: View {
    let title: Text
    let selected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            title.font(.subheadline.weight(selected ? .semibold : .regular))
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 4).padding(.vertical, 8)
                .frame(minWidth: 44, maxWidth: .infinity, minHeight: 44)
                .foregroundStyle(selected ? TalosPalette.blue : TalosPalette.dim)
                .background {
                    if selected {
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .fill(TalosPalette.raised)
                            .shadow(color: .black.opacity(0.08), radius: 2, y: 1)
                            .padding(.vertical, 4)
                    }
                }
                .contentShape(Rectangle())
        }
        .buttonStyle(ModelControlStyle())
        .disabled(selected)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

struct ModelField: View {
    let title: LocalizedStringKey
    let value: Text
    var provider: String? = nil
    let symbol: String
    @ScaledMetric(relativeTo: .subheadline) private var valueSize: CGFloat = 14

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 10) {
                Text(title).foregroundStyle(TalosPalette.dim)
                Spacer(minLength: 0)
                selection
            }
            VStack(alignment: .leading, spacing: 6) {
                Text(title).foregroundStyle(TalosPalette.dim)
                selection
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.subheadline).padding(.horizontal, 14).padding(.vertical, 10)
        .frame(maxWidth: .infinity, minHeight: 54)
        .background(TalosPalette.base, in: RoundedRectangle(cornerRadius: 16))
        .overlay(RoundedRectangle(cornerRadius: 16).strokeBorder(TalosPalette.line))
        .contentShape(Rectangle())
    }

    private var selection: some View {
        HStack(spacing: 8) {
            if let provider { ProviderIcon(id: provider, size: 23) }
            value.font(.system(size: valueSize, weight: .regular)).foregroundStyle(TalosPalette.ink)
                .fixedSize(horizontal: false, vertical: true).multilineTextAlignment(.leading)
            Image(systemName: symbol).font(.footnote.weight(.medium)).foregroundStyle(TalosPalette.dim)
                .accessibilityHidden(symbol != "lock" || provider == nil)
                .accessibilityLabel("创建后无法更换")
        }
    }
}

/// A Computer may advertise dozens of models. Keep effort and access in reach.
struct ModelDisclosure<Content: View>: View {
    let selected: String?
    @Binding var expanded: Bool
    var readOnly = false
    @ViewBuilder let content: (String) -> Content
    @State private var query = ""

    var body: some View {
        let label = ModelField(title: "模型", value: selected.flatMap { $0.isEmpty ? nil : Text(verbatim: $0) } ?? Text("默认"),
                               symbol: readOnly ? "lock" : (expanded ? "chevron.up" : "chevron.down"))
        Group {
            if readOnly {
                label.accessibilityElement(children: .combine)
            } else {
                Button { expanded.toggle() } label: { label }.buttonStyle(ModelControlStyle())
            }
        }
        .accessibilityIdentifier("session.models")
        if expanded && !readOnly {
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
                    if !showingProviders && store.provider != "kernel" {
                        Button {
                            Task { await store.loadCatalog(refresh: true) }
                        } label: {
                            Image(systemName: "arrow.clockwise").frame(width: 44, height: 44)
                        }
                        .disabled(store.catalogLoading || store.sending)
                        .accessibilityLabel("刷新模型列表")
                    }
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
                    if store.usesDraftSettings { permissions.disabled(!store.catalogReady) }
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
            if store.isSide {
                let title = store.sessionID == nil ? talosLocalized("侧聊") : store.title
                if choice.effective == .fullAccess {
                    Text("允许会话“\(title)”在“\(store.context)”上完全访问？这将解除当前会话的沙箱限制。")
                } else {
                    Text("将在“\(store.context)”的会话“\(title)”中自动批准安全操作，风险命令仍需确认。")
                }
            } else if choice.effective == .fullAccess {
                Text("允许“\(store.context)”上的新会话（\(store.providerName)）完全访问？这将解除当前会话的沙箱限制。")
            } else {
                Text("在“\(store.context)”上的新会话（\(store.providerName)）中自动批准安全操作，风险命令仍需确认。")
            }
        }
    }

    @ViewBuilder private var permissions: some View {
        if !store.permissionModes.isEmpty || store.defaultPermissionMode != nil || store.draft.permissionMode != nil {
            PermissionSectionTitle()
            if store.hasUnavailablePermission {
                Button("清除失效的权限设置") { chooseAccess(nil) }
                    .font(.callout)
                    .disabled(store.catalogLoading || store.catalogFailure != nil)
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
            PermissionOption(mode: mode, selected: selected, needsConfirmation: store.needsAccessConfirmation)
        }
    }

    private var providerRow: some View {
        ModelField(title: "Agent Provider", value: Text(verbatim: store.providerName), provider: store.provider,
                   symbol: canChooseProvider ? "chevron.right" : "lock")
            .padding(.bottom, 10)
    }

    @ViewBuilder private var models: some View {
        if store.catalogLoading {
            ProgressView("正在加载模型…").font(.footnote).frame(maxWidth: .infinity, minHeight: 53)
        }
        if let error = store.catalogFailure {
            note(LocalizedStringKey(error))
            Button("重新加载") { Task { await store.loadCatalog(refresh: true) } }
                .foregroundStyle(TalosPalette.blue).frame(minHeight: 44)
        }
        Group {
            if !store.models.isEmpty || store.draft.model != nil {
                ModelDisclosure(selected: store.draft.model?.name ?? store.inheritedModel?.name, expanded: $showingModels) { query in
                    if query.isEmpty && !store.isSide {
                        choice(talosLocalized("默认"), selected: store.draft.model == nil) {
                            store.selectModel(nil)
                            showingModels = false
                        }
                    }
                    let matches = store.models.filter { $0.matches(query) }
                    ForEach(matches) { model in
                        choice(model.name, detail: model.provider, selected: (store.draft.model ?? store.inheritedModel)?.id == model.id) {
                            store.selectModel(store.inheritedModel?.id == model.id ? nil : model)
                            showingModels = false
                        }
                    }
                    if matches.isEmpty && !query.isEmpty { note("没有匹配的模型") }
                }
                if let model = store.draft.model ?? store.inheritedModel, !model.efforts.isEmpty {
                    Text("推理强度").font(.subheadline.weight(.semibold)).foregroundStyle(TalosPalette.ink)
                        .padding(.top, 22).padding(.bottom, 9)
                    EffortSelector(count: model.efforts.count) {
                        ForEach(model.efforts, id: \.self) { effort in
                            EffortOption(title: Text(verbatim: effortLabel(effort)), selected: (store.draft.model == nil ? store.inheritedEffort : store.draft.effort) == effort) {
                                if store.draft.model == nil { store.selectModel(model) }
                                store.setEffort(effort)
                            }
                        }
                    }
                    note("推理强度越高，回复可能需要更长时间。")
                }
            } else if !store.catalogLoading && store.catalogFailure == nil {
                note("使用 Agent Provider 的默认模型。")
            }
        }
        .disabled(!store.catalogReady)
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

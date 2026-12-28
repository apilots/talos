#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

struct WorkspaceTools: View {
    let choose: (WorkspaceAction) -> Void
    @Environment(\.dynamicTypeSize) private var size
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            VStack(spacing: 0) {
                HStack {
                    Text("更多功能").font(.title3.bold()).accessibilityAddTraits(.isHeader)
                    Spacer()
                    Button { dismiss() } label: {
                        Image(systemName: "xmark").frame(width: 44, height: 44)
                            .background(TalosPalette.light, in: Circle())
                    }
                    .accessibilityLabel("关闭")
                }
                LazyVGrid(columns: size.isAccessibilitySize
                          ? [GridItem(.adaptive(minimum: 145), spacing: 10)]
                          : Array(repeating: GridItem(.flexible(), spacing: 10), count: 3), spacing: 10) {
                    ForEach(WorkspaceAction.tools) { action in
                        Button { choose(action) } label: {
                            VStack(spacing: 10) {
                                Image(systemName: action.symbol).font(.title2)
                                Text(action.title).font(.subheadline.weight(.medium))
                                    .multilineTextAlignment(.center)
                                    .lineLimit(size.isAccessibilitySize ? nil : 1)
                                    .minimumScaleFactor(size.isAccessibilitySize ? 1 : 0.78)
                            }
                            .padding(.vertical, 12)
                            .frame(maxWidth: .infinity, minHeight: 92)
                            .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 19))
                        }
                        .accessibilityIdentifier("workspace." + action.rawValue)
                    }
                }
                .padding(.top, 18).padding(.bottom, 16)
                TalosPalette.line.frame(height: 1)
                Button { choose(.settings) } label: {
                    HStack {
                        Label("设置", systemImage: "gearshape")
                        Spacer()
                        Image(systemName: "chevron.forward").font(.caption).foregroundStyle(TalosPalette.muted)
                    }
                    .font(.callout.weight(.medium))
                    .frame(minHeight: 57).contentShape(Rectangle())
                }
                .accessibilityIdentifier("workspace.settings")
            }
            .padding(.horizontal, 22).padding(.vertical, 14)
        }
        .buttonStyle(.plain)
        .foregroundStyle(TalosPalette.ink)
        .background(TalosPalette.panel.ignoresSafeArea())
        .presentationBackground(TalosPalette.panel).presentationCornerRadius(30)
        .presentationDetents([.height(410), .large])
        .presentationDragIndicator(.visible)
    }
}

private extension WorkspaceAction {
    var title: LocalizedStringKey {
        switch self {
        case .projects: "项目"
        case .files: "文件"
        case .plugins: "插件"
        case .memory: "记忆"
        case .automation: "自动化"
        case .computers: "设备"
        default: "工作区"
        }
    }

    var symbol: String {
        switch self {
        case .projects: "folder"
        case .files: "doc.on.doc"
        case .plugins: "puzzlepiece.extension"
        case .memory: "brain"
        case .automation: "clock.arrow.circlepath"
        case .computers: "desktopcomputer"
        default: "square.grid.2x2"
        }
    }
}

struct ComputerPicker: View {
    let computers: [Computer]
    let currentID: String?
    var forAction = false
    var refreshing = false
    var failed = false
    var refresh: () -> Void = {}
    var connection: () -> Void = {}
    let choose: (Computer?) -> Void
    @State private var search = ""
    @State private var offline: Computer?
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let choices = ComputerChoices(entries: computers)
        let online = choices.matches(search, available: true)
        let unavailable = choices.matches(search, available: false)
        NavigationStack {
            List {
                if failed {
                    Text("无法刷新电脑列表")
                    Button("重试", action: refresh)
                } else {
                    if refreshing { ProgressView("刷新中") }
                    Group {
                        if !forAction && search.isEmpty {
                            Button { choose(nil) } label: {
                                deviceLabel(Text("全部设备"), symbol: "rectangle.on.rectangle", selected: currentID == nil)
                            }
                            .accessibilityAddTraits(currentID == nil ? .isSelected : [])
                            .accessibilityIdentifier("computers.all")
                        }
                        if !online.isEmpty {
                            Section("在线设备") {
                                ForEach(online) { computer in
                                    Button { choose(computer) } label: {
                                        deviceLabel(Text(verbatim: choices.label(for: computer)),
                                                    symbol: "laptopcomputer", online: true,
                                                    selected: !forAction && computer.id == currentID)
                                    }
                                    .accessibilityAddTraits(!forAction && computer.id == currentID ? .isSelected : [])
                                    .accessibilityIdentifier("computers.online")
                                }
                            }
                        }
                        if !unavailable.isEmpty {
                            Section("离线设备") {
                                ForEach(unavailable) { computer in
                                    Button { offline = computer } label: {
                                        deviceLabel(Text(verbatim: choices.label(for: computer)),
                                                    symbol: "desktopcomputer", online: false)
                                    }
                                }
                            }
                        }
                        if online.isEmpty && unavailable.isEmpty { Text("没有匹配的设备") }
                    }
                    .listRowBackground(Color.clear)
                    .listRowSeparatorTint(TalosPalette.line)
                    .disabled(refreshing)
                }
                Button(action: connection) {
                    HStack(spacing: 7) {
                        Label("连接服务", systemImage: "cloud")
                        Image(systemName: "chevron.forward")
                    }
                    .font(.footnote).foregroundStyle(TalosPalette.muted)
                    .frame(maxWidth: .infinity, minHeight: 44).contentShape(Rectangle())
                }
                .listRowBackground(Color.clear).listRowSeparator(.hidden)
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .background(TalosPalette.panel.ignoresSafeArea())
            .environment(\.defaultMinListRowHeight, 62)
            .tint(TalosPalette.ink)
            .searchable(text: $search, placement: .navigationBarDrawer(displayMode: .always), prompt: "搜索设备")
            .navigationTitle(forAction ? "选择执行设备" : "选择设备")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("关闭") { dismiss() } }
                ToolbarItem(placement: .primaryAction) {
                    Button("刷新电脑列表", systemImage: "arrow.clockwise", action: refresh).disabled(refreshing)
                }
            }
            .alert(item: $offline) { computer in
                Alert(title: Text("\(computer.name) 已离线"),
                      message: Text("唤醒电脑，确认已联网。在 Talos Desktop 上登录同一账号，然后重新检查状态。"),
                      primaryButton: .default(Text("重新检查状态"), action: refresh),
                      secondaryButton: .cancel(Text("选择其他电脑")))
            }
        }
        .presentationDetents([.medium, .large])
        .presentationBackground(TalosPalette.panel).presentationCornerRadius(30)
        .presentationDragIndicator(.visible)
    }

    private func deviceLabel(_ title: Text, symbol: String, online: Bool? = nil, selected: Bool = false) -> some View {
        HStack(spacing: 12) {
            Image(systemName: symbol).font(.body)
                .foregroundStyle(selected ? TalosPalette.blue : TalosPalette.dim)
                .frame(minWidth: 36, minHeight: 36)
                .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 12))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                title.font(.callout.weight(.medium))
                if let online {
                    HStack(spacing: 5) {
                        Circle().fill(online ? TalosPalette.green : TalosPalette.muted).frame(width: 7, height: 7)
                        Text(online ? "在线" : "离线").font(.footnote).foregroundStyle(TalosPalette.muted)
                    }
                }
            }
            Spacer(minLength: 0)
            Image(systemName: selected ? "checkmark" : "chevron.forward").font(.subheadline)
                .foregroundStyle(selected ? TalosPalette.blue : TalosPalette.muted)
        }
        .multilineTextAlignment(.leading)
        .contentShape(Rectangle())
    }
}
#endif

#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
public struct PluginListView: View {
    private let service: any WorkspaceServing
    private let computer: String
    @State private var catalog = WorkspaceLoad<[WorkspacePlugin]>()
    @State private var kind: WorkspacePlugin.Kind = .plugin
    @State private var query = ""
    @State private var selected: WorkspacePlugin?
    @State private var revision = 0

    public init(service: any WorkspaceServing, computer: String = "", kind: WorkspacePlugin.Kind = .plugin) {
        _kind = State(initialValue: kind)
        self.service = service
        self.computer = computer
    }

    public var body: some View {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
        let matches = (catalog.value ?? []).filter {
            $0.kind == kind && (term.isEmpty || $0.name.localizedCaseInsensitiveContains(term)
                                  || $0.summary.localizedCaseInsensitiveContains(term))
        }
        WorkspaceCollection(title: "插件", prompt: "搜索插件", computer: computer, query: $query) {
            Picker("插件类型", selection: $kind) {
                Text("插件").tag(WorkspacePlugin.Kind.plugin)
                Text("Skill").tag(WorkspacePlugin.Kind.skill)
                Text("MCP").tag(WorkspacePlugin.Kind.mcp)
            }.pickerStyle(.segmented)
        } rows: {
            WorkspaceStatus(load: catalog, empty: matches.isEmpty, filtered: !term.isEmpty) { revision += 1 }
            if !matches.isEmpty {
                Group {
                    if kind == .skill { Text("本地技能") } else { Text("已安装") }
                }.font(.footnote.weight(.medium)).foregroundStyle(TalosPalette.muted).padding(.top, 16).padding(.bottom, 7)
            }
            ForEach(matches) { entry in
                Button { selected = entry } label: {
                    WorkspaceRow(symbol: entry.symbol, color: entry.color, name: entry.name) {
                        Text(verbatim: entry.summary)
                    } status: {
                        entry.status.foregroundStyle(entry.enabled == true ? TalosPalette.green : TalosPalette.muted)
                    }
                }.buttonStyle(.plain)
            }
        }
        .task(id: LoadKey(kind: kind, revision: revision)) { await reload() }
        .refreshable { await reload() }
        .sheet(item: $selected) { entry in
            PluginDetail(service: service, entry: entry, computer: computer) { revision += 1 }
        }
    }

    private struct LoadKey: Equatable {
        let kind: WorkspacePlugin.Kind
        let revision: Int
    }

    private func reload() async {
        let local = kind == .skill
        await catalog.load {
            if local { return try await service.skills() }
            return try await service.plugins()
        }
    }
}

struct PluginDetail: View {
    let service: any WorkspaceServing
    let entry: WorkspacePlugin
    let computer: String
    let changed: () -> Void
    @State private var detail = WorkspaceLoad<WorkspacePlugin>()
    @State private var revision = 0
    @State private var confirming = false
    @State private var submission: Task<Void, Never>?
    private var submitting: Bool { submission != nil }
    @State private var uncertain = false

    var body: some View {
        WorkspaceSheet(title: entry.name) {
            WorkspaceStatus(load: detail) { revision += 1 }
            if let current = detail.value {
                HStack(spacing: 12) {
                    ActivityGlyph(current.symbol, color: current.color, size: 42)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(current.kindTitle).font(.callout.weight(.semibold))
                        if !computer.isEmpty {
                            (Text(verbatim: computer + " · ") + current.status).font(.footnote).foregroundStyle(TalosPalette.muted)
                        } else {
                            current.status.font(.footnote).foregroundStyle(TalosPalette.muted)
                        }
                    }
                }
                Text(verbatim: current.summary).font(.callout).textSelection(.enabled).lineSpacing(6)
                if uncertain {
                    Text("未能确认操作结果，请核对最新状态。").font(.footnote).foregroundStyle(TalosPalette.gold)
                }
                if current.kind == .plugin, current.canToggle, let enabled = current.enabled {
                    Button {
                        confirming = true
                    } label: {
                        Group {
                            if submitting { ProgressView() }
                            else if enabled { Text("停用插件") }
                            else { Text("启用插件") }
                        }
                        .font(.callout.weight(.semibold))
                        .frame(maxWidth: .infinity, minHeight: 53)
                        .background(TalosPalette.light, in: Capsule())
                    }
                    .disabled(submitting)
                    .confirmationDialog(enabled ? Text("停用插件？") : Text("启用插件？"),
                                        isPresented: $confirming, titleVisibility: .visible) {
                        Button {
                            guard submission == nil else { return }
                            submission = Task { await update(current, enabled: !enabled) }
                        } label: { enabled ? Text("停用插件") : Text("启用插件") }
                        Button("取消", role: .cancel) {}
                    } message: {
                        Text(verbatim: [computer, current.name].filter { !$0.isEmpty }.joined(separator: " · "))
                    }
                }
                if !current.detail.isEmpty && current.detail != current.summary {
                    Text(verbatim: current.detail).textSelection(.enabled).lineSpacing(5).foregroundStyle(TalosPalette.dim)
                }
            }
        }
        .interactiveDismissDisabled(submitting)
        .disabled(submitting)
        .onDisappear { submission?.cancel() }
        .task(id: revision) { await detail.load { try await service.plugin(entry) } }
    }

    private func update(_ current: WorkspacePlugin, enabled: Bool) async {
        defer { submission = nil }
        await detail.load(keepingValue: true) { try await service.setPluginEnabled(enabled, for: current) }
        guard !Task.isCancelled else { return }
        changed()
        uncertain = detail.failure != nil
        if uncertain, detail.failure != .forbidden, detail.failure != .unauthorized {
            await detail.load { try await service.plugin(current) }
        }
    }
}

private extension WorkspacePlugin {
    var kindTitle: LocalizedStringKey {
        switch kind {
        case .plugin: "插件"
        case .skill: "Skill"
        case .mcp: "MCP"
        }
    }
    var symbol: String {
        switch kind {
        case .plugin: "puzzlepiece.extension"
        case .skill: "book.closed"
        case .mcp: "server.rack"
        }
    }
    var color: Color { kind == .skill ? TalosPalette.gold : TalosPalette.blue }
    var status: Text {
        guard let enabled else { return Text("只读") }
        return enabled ? Text("已启用") : Text("已停用")
    }
}
#endif

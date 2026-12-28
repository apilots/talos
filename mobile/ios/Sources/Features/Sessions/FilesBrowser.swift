#if os(iOS)
import ExecutionFeature
import SwiftUI
import TalosModels
import TalosUI

struct FilesBrowser: View {
    let scope: SessionScope
    @State private var project: SessionProject?
    @State private var projects: [SessionProject] = []
    @State private var failure: String?
    @State private var target: FilePreviewTarget?
    @State private var destination: FileDestination?
    @State private var openChat = false
    @State private var revision = 0

    init(scope: SessionScope, project: SessionProject? = nil) {
        self.scope = scope
        _project = State(initialValue: project)
    }

    var body: some View {
        VStack(spacing: 0) {
            Menu {
                Button("个人文件") { project = nil }
                ForEach(projects) { item in
                    Button { project = item } label: { Text(verbatim: item.name) }
                        .disabled(!item.available)
                }
            } label: {
                HStack {
                    if let project { Text(verbatim: project.name) } else { Text("个人文件") }
                    Image(systemName: "chevron.down").font(.caption)
                    Spacer()
                    Text(verbatim: scope.computerName).foregroundStyle(TalosPalette.muted)
                }
                .font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.ink)
                .frame(minHeight: 44).padding(.horizontal, 22)
            }
            if let failure {
                Text(LocalizedStringKey(failure)).font(.footnote)
                Button("重试") { revision += 1 }
            }
            FileRows(scope: scope, projectID: project?.id) { target = FilePreviewTarget(id: $0.id) }
                .id(project?.id)
        }
        .background(TalosPalette.base.ignoresSafeArea())
        .navigationTitle("文件")
        .navigationBarTitleDisplayMode(.inline)
        .sheet(item: $target, onDismiss: { openChat = destination != nil }) { file in
            FilePreviewSheet(scope: scope, projectID: project?.id, target: file) { result in
                destination = result
                target = nil
            }
        }
        .navigationDestination(isPresented: $openChat) {
            if let destination {
                SessionConversationView(scope: scope, session: destination.session, project: destination.project)
            }
        }
        .onChange(of: openChat) { _, active in if !active { destination = nil } }
        .task(id: revision) {
            do {
                let items = try await scope.service.projects()
                guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                projects = items
                failure = nil
            } catch {
                guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                failure = scope.explain(error, fallback: "暂时无法获取项目。")
            }
        }
    }
}

struct FileRows: View {
    @State private var store: FilesStore
    @State private var search = ""
    @State private var revision = 0
    let kinds: [String]?
    let selected: [SessionAttachment]
    let choose: (SessionAttachment) -> Void

    init(scope: SessionScope, projectID: String?, kinds: [String]? = nil,
         selected: [SessionAttachment] = [], choose: @escaping (SessionAttachment) -> Void) {
        _store = State(initialValue: FilesStore(scope: scope, projectID: projectID))
        self.kinds = kinds
        self.selected = selected
        self.choose = choose
    }

    var body: some View {
        let rows = store.matching(search).filter { kinds?.contains($0.kind) ?? true }
        let groups = Dictionary(grouping: rows) { file in
            Calendar.current.startOfDay(for: store.dates[file.id] ?? .distantPast)
        }
        List {
            if let failure = store.failure {
                Text(LocalizedStringKey(failure)).foregroundStyle(TalosPalette.gold)
                Button("重试") { revision += 1 }
            }
            if store.loading { ProgressView().frame(maxWidth: .infinity) }
            if rows.isEmpty && !store.loading && store.failure == nil { Text("暂无可用文件") }
            ForEach(groups.keys.sorted(by: >), id: \.self) { date in
                Section {
                    ForEach(groups[date] ?? []) { file in
                        let checked = selected.contains { $0.id == file.id }
                        Button { choose(file) } label: {
                            HStack(spacing: 14) {
                                FileLabel(file: file)
                                Spacer()
                                Image(systemName: checked ? "checkmark.circle.fill" : kinds == nil ? "chevron.right" : "circle")
                                    .foregroundStyle(checked ? TalosPalette.blue : TalosPalette.muted)
                            }
                            .frame(minHeight: 77).contentShape(Rectangle())
                        }
                        .listRowInsets(EdgeInsets(top: 0, leading: 22, bottom: 0, trailing: 22))
                        .listRowSeparator(.hidden)
                        .listRowBackground(Color.clear)
                        .accessibilityAddTraits(checked ? .isSelected : [])
                    }
                } header: {
                    if date > Date.distantPast {
                        Text(date, style: .date)
                            .font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
                    }
                }
            }
        }
        .listStyle(.plain).buttonStyle(.plain).privacySensitive()
        .scrollContentBackground(.hidden)
        .background(kinds == nil ? TalosPalette.base : TalosPalette.panel)
        .searchable(text: $search, placement: .navigationBarDrawer(displayMode: .always), prompt: "搜索文件")
        .task(id: revision) { await store.reload() }
        .refreshable { await store.reload() }
    }
}

struct FileLabel: View {
    let file: SessionAttachment
    var title: String? = nil
    var compact = false
    private var glyph: (symbol: String, color: Color) {
        if file.isImage { return ("photo", TalosPalette.blue) }
        switch (file.filename as NSString).pathExtension.lowercased() {
        case "csv", "xls", "xlsx": return ("tablecells", TalosPalette.green)
        case "json": return ("curlybraces", .purple)
        default: return ("doc.text", TalosPalette.blue)
        }
    }

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: glyph.symbol).font(.title3)
                .foregroundStyle(glyph.color)
                .frame(minWidth: 42, minHeight: 42)
                .background(glyph.color.opacity(0.11), in: RoundedRectangle(cornerRadius: 14))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                let name = title.flatMap { $0.isEmpty ? nil : $0 } ?? file.filename
                Text(verbatim: name).font(.callout.weight(.medium)).lineLimit(2).truncationMode(.middle)
                HStack {
                    if name != file.filename {
                        Text(verbatim: file.filename).lineLimit(1).truncationMode(.middle)
                    }
                    Text(Int64(clamping: file.sizeBytes), format: .byteCount(style: .file))
                    if !compact {
                        Text(verbatim: file.mimeType)
                        if file.projectID == nil { Text("个人文件") }
                    }
                }
                .font(.footnote).foregroundStyle(TalosPalette.muted)
            }
        }
        .foregroundStyle(TalosPalette.ink).multilineTextAlignment(.leading)
    }
}
#endif

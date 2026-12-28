import Foundation
import TalosModels

extension SessionAttachment {
    var isMarkdown: Bool {
        let mime = mimeType.split(separator: ";").first?.lowercased()
        return mime == "text/markdown" || mime == "text/x-markdown" ||
            ["md", "markdown"].contains((filename as NSString).pathExtension.lowercased())
    }
}

public enum SessionFileCategory: Sendable { case published, uploads }

public protocol SessionArtifactsServing: Sendable {
    func sessionFiles(_ category: SessionFileCategory, sessionID: String,
                      projectID: String?, cursor: String?) async throws -> SessionFilesPage
}

public struct SessionFilesPage: Sendable {
    public let items: [SessionFileItem]
    public let nextCursor: String?
    public init(items: [SessionFileItem], nextCursor: String?) {
        self.items = items
        self.nextCursor = nextCursor
    }
}

public struct SessionFileItem: Sendable {
    let category: SessionFileCategory
    let file: SessionAttachment
    let date: Date
    let title: String?
    public init(category: SessionFileCategory, file: SessionAttachment, date: Date, title: String? = nil) {
        self.category = category
        self.file = file
        self.date = date
        self.title = title
    }
}

struct SessionFileGroup: Identifiable {
    let first: SessionFileItem
    let showsTime: Bool
    private(set) var photos: [SessionAttachment]
    var id: String { first.file.id }

    /// Keep adjacent photos together without moving them across a source, document or day boundary.
    static func timeline(_ items: [SessionFileItem], filter: SessionFileCategory? = nil,
                         calendar: Calendar = .current) -> [Self] {
        var rows = [Self]()
        var ids = Set<String>()
        let visible = items.filter { filter == nil || $0.category == filter }
        for item in visible.sorted(by: { $0.date > $1.date }) where ids.insert(item.file.id).inserted {
            if item.file.isImage, let previous = rows.indices.last, !rows[previous].photos.isEmpty,
               rows[previous].first.category == item.category,
               calendar.isDate(item.date, inSameDayAs: rows[previous].first.date),
               rows[previous].first.date.timeIntervalSince(item.date) < 300 {
                rows[previous].photos.append(item.file)
            } else {
                let showsTime = rows.last.map {
                    $0.first.category != item.category || !calendar.isDate(item.date, equalTo: $0.first.date, toGranularity: .minute)
                } ?? true
                rows.append(Self(first: item, showsTime: showsTime, photos: item.file.isImage ? [item.file] : []))
            }
        }
        return rows
    }
}

#if os(iOS)
import ExecutionFeature
import SwiftUI
import TalosUI

struct SessionArtifactsSheet: View {
    let scope: SessionScope
    let sessionID: String
    let projectID: String?
    let service: any SessionArtifactsServing
    @Environment(\.dismiss) private var dismiss
    @Environment(\.sessionReady) private var ready
    @State private var category: SessionFileCategory?
    @State private var preview: FilePreviewTarget?

    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                Picker("Artifacts", selection: $category) {
                    Text("全部").tag(SessionFileCategory?.none)
                    Text("会话产物").tag(SessionFileCategory?.some(.published))
                    Text("上传附件").tag(SessionFileCategory?.some(.uploads))
                }
                .pickerStyle(.segmented).padding(.horizontal, 20).padding(.vertical, 10)
                if ready {
                    SessionFileTimeline(scope: scope.scoped(projectID: projectID), service: service,
                                        sessionID: sessionID, projectID: projectID, category: category) {
                        preview = FilePreviewTarget(id: $0.id)
                    }
                }
            }
            .background(TalosPalette.base.ignoresSafeArea())
            .navigationTitle("Artifacts")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("关闭", systemImage: "xmark") { dismiss() }
                }
            }
            .sheet(item: $preview) {
                FilePreviewSheet(scope: scope, projectID: projectID, target: $0)
            }
        }
        .onChange(of: ready) { if !ready { dismiss() } }
        .privacySensitive()
    }
}

private struct SessionFileTimeline: View {
    let scope: SessionScope
    let service: any SessionArtifactsServing
    let sessionID: String
    let projectID: String?
    let category: SessionFileCategory?
    let open: (SessionAttachment) -> Void
    @State private var items = [SessionFileItem]()
    @State private var loading = true
    @State private var failures = [SessionFileCategory: String]()
    @State private var revision = 0

    var body: some View {
        let rows = SessionFileGroup.timeline(items, filter: category)
        let failure = category.map { failures[$0] } ?? failures.values.first
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 18) {
                ForEach(rows) { row in
                    VStack(alignment: .leading, spacing: 8) {
                        if row.showsTime {
                            HStack(spacing: 6) {
                                if category == nil {
                                    Text(row.first.category == .published ? "会话产物" : "上传附件")
                                    Text(verbatim: "·")
                                }
                                Text(row.first.date, format: .dateTime.month().day().hour().minute())
                            }
                            .font(.footnote).foregroundStyle(TalosPalette.muted)
                        }
                        if row.photos.isEmpty {
                            Button { open(row.first.file) } label: {
                                HStack {
                                    FileLabel(file: row.first.file, title: row.first.title, compact: true)
                                    Spacer()
                                    Image(systemName: "chevron.right").font(.caption).foregroundStyle(TalosPalette.muted)
                                }.contentShape(Rectangle())
                            }.buttonStyle(.plain)
                        } else {
                            SessionPhotos(identifier: "artifacts.photo", photos: row.photos,
                                          reader: MessageFiles(scope: scope, projectID: projectID))
                        }
                    }
                }
                if let failure {
                    Text(LocalizedStringKey(failure)).foregroundStyle(.secondary)
                    Button("重试") { revision += 1 }
                }
                if loading { ProgressView().frame(maxWidth: .infinity) }
                if !loading && rows.isEmpty && failure == nil {
                    Text("暂无可用文件").foregroundStyle(.secondary).frame(maxWidth: .infinity).padding(.top, 70)
                }
            }
            .padding(20)
        }
        .id(category)
        .refreshable { await load() }
        .task(id: revision) { await load() }
    }

    private func load() async {
        guard scope.drafts.isCurrent else { return }
        loading = true
        defer { loading = false }
        async let published = fetch(.published)
        async let uploads = fetch(.uploads)
        let results = await [published, uploads]
        guard !Task.isCancelled, scope.drafts.isCurrent else { return }
        items = results.flatMap { $0.items }
        failures = Dictionary(uniqueKeysWithValues: results.compactMap { result in
            result.failure.map { (result.category, $0) }
        })
    }

    private func fetch(_ category: SessionFileCategory) async
        -> (category: SessionFileCategory, items: [SessionFileItem], failure: String?) {
        do {
            var items = [SessionFileItem]()
            var cursor: String?
            var seen = Set<String>()
            repeat {
                let page = try await service.sessionFiles(category, sessionID: sessionID, projectID: projectID, cursor: cursor)
                guard !Task.isCancelled, scope.drafts.isCurrent else { return (category, [], nil) }
                guard page.items.allSatisfy({ $0.category == category && scope.drafts.owns($0.file) }) else { throw ServiceError.forbidden }
                items += page.items
                cursor = page.nextCursor
                if let cursor, cursor.isEmpty || !seen.insert(cursor).inserted { throw ServiceError.invalidResponse }
            } while cursor != nil
            return (category, items, nil)
        } catch {
            guard !Task.isCancelled, scope.drafts.isCurrent else { return (category, [], nil) }
            return (category, [], scope.explain(error, fallback: "暂时无法读取文件。"))
        }
    }
}
#endif

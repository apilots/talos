import Observation
import TalosModels

@MainActor @Observable
final class TeamLibraryStore {
    let context: TeamChatContext
    private(set) var files: [SessionAttachment] = []
    private(set) var failure: String?
    private(set) var loading = false
    private var revision = 0

    init(context: TeamChatContext) { self.context = context }

    func reload() async {
        revision += 1
        let generation = revision
        func current() -> Bool { generation == revision && context.scope.drafts.isCurrent && !Task.isCancelled }
        guard current() else { return }
        loading = true
        failure = nil
        files.removeAll()
        defer { if generation == revision { loading = false } }
        do {
            guard let service = context.scope.service as? any AgentLibraryServing,
                  let id = context.member.conversationSessionID,
                  let session = try await context.verify(sessionID: id) else { throw ServiceError.forbidden }
            let scope = context.scope.scoped(projectID: session.projectID)
            var seen = Set<String>()
            var visited = Set<String>()
            var cursor: String?
            var result: [SessionAttachment] = []
            repeat {
                guard current() else { return }
                let page = try await service.agentFiles(agentID: context.member.id, sessionID: id, cursor: cursor)
                guard current() else { return }
                guard page.files.allSatisfy(scope.drafts.owns) else { throw ServiceError.forbidden }
                result += page.files.filter { seen.insert($0.id).inserted }
                cursor = page.nextCursor
                if let cursor, !visited.insert(cursor).inserted { throw ServiceError.invalidResponse }
            } while cursor != nil
            files = result
        } catch {
            guard current() else { return }
            failure = context.scope.explain(error, fallback: "暂时无法读取文件。")
        }
    }
}

#if os(iOS)
import ExecutionFeature
import SwiftUI
import TalosUI

struct TeamChatLibrary: View {
    @State private var store: TeamLibraryStore
    @State private var selected: SessionAttachment?
    @Environment(\.sessionReady) private var ready
    let established: Bool

    init(context: TeamChatContext, established: Bool) {
        _store = State(initialValue: TeamLibraryStore(context: context))
        self.established = established
    }

    var body: some View {
        let context = store.context
        List {
            Section {
                TeamMemberLabel(member: context.member)
                Text(verbatim: context.team.name + " · " + context.scope.computerName)
                    .font(.footnote).foregroundStyle(.secondary)
            } footer: {
                Text("仅显示此成员对话中你有权查看的文件。")
            }
            Section {
                if !ready { Text("等待重新连接…") }
                else if store.loading { ProgressView() }
                else if let failure = store.failure {
                    Text(LocalizedStringKey(failure))
                    Button("重试") { Task { await store.reload() } }
                } else if store.files.isEmpty {
                    Text("对话中暂无文件。").foregroundStyle(.secondary)
                } else {
                    ForEach(store.files) { file in
                        Button { selected = file } label: { FileLabel(file: file) }
                            .buttonStyle(.plain).accessibilityIdentifier("team.library.file.\(file.id)")
                    }
                }
            }
        }
        .navigationTitle("资料库")
        .task(id: ready && established) {
            if ready && established { await store.reload() } else { selected = nil }
        }
        .refreshable { if ready && established { await store.reload() } }
        .sheet(item: $selected) { file in
            FilePreviewSheet(scope: context.scope.scoped(projectID: file.projectID), projectID: file.projectID,
                             target: FilePreviewTarget(id: file.id))
        }
    }
}
#endif

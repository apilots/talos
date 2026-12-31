#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

struct SessionWorktreePanel: View {
    let store: ConversationStore
    let ready: Bool
    @Environment(\.scenePhase) private var phase
    @State private var choosing = false
    @State private var confirming: SessionWorktree.Removal?
    @State private var fresh: SessionWorktreeStore.FreshRequest?

    private struct WatchKey: Equatable {
        let revision: Int
        let turn: String?
        let waiting: Bool
        let approved: Bool
    }

    private var watchKey: WatchKey? {
        guard active else { return nil }
        return WatchKey(revision: store.refreshID, turn: store.snapshot?.activeTurnID,
                        waiting: store.snapshot?.waitingForInput == true, approved: model.status.removal?.state == .approved)
    }

    private var model: SessionWorktreeStore { store.worktree }
    private var active: Bool { ready && phase == .active && store.project?.available != false }

    var body: some View {
        if let id = store.sessionID, store.child == nil {
            VStack(alignment: .leading, spacing: 4) {
                if let path = model.unavailablePath {
                    Label("工作树不可用", systemImage: "exclamationmark.triangle").foregroundStyle(TalosPalette.gold)
                    Text(verbatim: path).font(.caption.monospaced()).lineLimit(2).truncationMode(.middle)
                    HStack {
                        Button("重新绑定") { choosing = true }
                        Button("解除绑定") { submit(.repair(checkout: nil, freshContext: nil)) }
                    }.buttonStyle(.bordered).controlSize(.regular)
                }
                if let removal = model.status.removal, removal.state == .pending, store.approval.current == nil {
                    Button("审核工作树删除请求", systemImage: "arrow.triangle.branch") { confirming = removal }
                        .frame(minHeight: 44)
                }
                if let failure = model.failure { Text(LocalizedStringKey(failure)).foregroundStyle(TalosPalette.gold) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, model.unavailablePath == nil ? 0 : 12)
            .font(.footnote)
            .disabled(!active || model.working || store.sending)
            .task(id: watchKey) {
                if active { await model.observe(scope: store.scope, sessionID: id) }
            }
            .onChange(of: model.freshRequest) { _, request in fresh = request }
            .sheet(isPresented: $choosing) {
                WorktreePicker(store: store, id: id) { path in
                    choosing = false
                    submit(.repair(checkout: path, freshContext: nil))
                }.presentationDetents([.medium, .large])
            }
            .alert("删除此工作树并保留分支？", isPresented: Binding(
                get: { confirming != nil }, set: { if !$0 { confirming = nil } }
            ), presenting: confirming) { item in
                Button("仅本次删除", role: .destructive) { submit(.respond(operationID: item.id, remove: true)) }
                Button("拒绝") { submit(.respond(operationID: item.id, remove: false)) }
                Button("取消", role: .cancel) {}
            } message: { item in
                Text(verbatim: item.checkout + "\n" + item.branch + " (" + item.head + ")\n")
                    + Text("已合入") + Text(verbatim: " " + item.mergedInto + " (" + item.mergeCommit + ")")
            }
            .alert("启用新的 Agent 上下文？", isPresented: Binding(
                get: { fresh != nil }, set: { if !$0 { fresh = nil } }
            ), presenting: fresh) { request in
                Button("继续") { submit(.repair(checkout: request.checkout, freshContext: request.expected)) }
                Button("取消", role: .cancel) { model.dismissFreshRequest() }
            } message: { _ in
                Text("继续将重置 Agent 上下文。聊天记录会保留。")
            }
            .id(id)
        }
    }

    private func submit(_ action: SessionWorktreeAction) {
        guard active, !store.sending else { return }
        Task { await model.change(action, store: store) }
    }
}

private struct WorktreePicker: View {
    let store: ConversationStore
    let id: String
    let select: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var paths: [String]?
    @State private var failure: String?

    var body: some View {
        NavigationStack {
            List {
                if let failure {
                    Text(LocalizedStringKey(failure))
                    Button("重试") { Task { await load() } }
                } else if let paths {
                    if paths.isEmpty { Text("没有可绑定的工作树。") }
                    ForEach(paths, id: \.self) { path in
                        Button { select(path) } label: { Text(verbatim: path).font(.callout.monospaced()) }
                    }
                } else { ProgressView() }
            }
            .navigationTitle("重新绑定").navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("取消") { dismiss() } }
            .task { await load() }
        }
    }

    private func load() async {
        failure = nil
        do { paths = try await store.worktree.candidates(scope: store.scope, sessionID: id) }
        catch { failure = store.scope.explain(error, fallback: "无法读取工作树列表。") }
    }
}
#endif

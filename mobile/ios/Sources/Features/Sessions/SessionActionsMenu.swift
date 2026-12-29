#if os(iOS)
import SwiftUI
import UIKit
import TalosModels
import TalosUI

/// Keep actions in the conversation. The list only opens a session.
struct SessionActionsMenu<Commands: View, Icon: View>: View {
    let store: ConversationStore
    let id: String
    let title: String
    let newChat: () -> Void
    let deleted: () -> Void
    @ViewBuilder let commands: () -> Commands
    @ViewBuilder let label: () -> Icon

    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    @State private var overview = false
    @State private var pinned: Bool?
    @State private var working = false
    @State private var confirming = false
    @State private var savingTitle = false
    @State private var renaming = false
    @State private var proposedTitle = ""
    @State private var cleanupFailed = false
    @State private var readFailed = false
    @State private var failure: String?

    private var available: Bool {
        store.project?.available != false && store.project?.id == store.projectID
    }

    private var editable: Bool {
        available && ready && store.scope.drafts.isCurrent && store.sessionID == id &&
            store.child == nil && store.scope.management != nil
    }

    var body: some View {
        Menu {
            if available {
                Button("新会话", systemImage: SessionIcons.newChat, action: newChat)
                    .disabled(!ready || store.sending)
            }
            Section {
                if editable, let pinned {
                    Button {
                        change(.pin(!pinned))
                    } label: {
                        Label(pinned ? "取消置顶" : "置顶", systemImage: pinned ? "pin.slash" : "pin")
                    }
                } else if editable && readFailed {
                    Button("重试", systemImage: "arrow.clockwise") { Task { await loadActions() } }
                }
                if editable {
                    Button("重命名", systemImage: "pencil") {
                        proposedTitle = title
                        renaming = true
                    }
                }
                Button("复制会话 ID", systemImage: "doc.on.doc") {
                    UIPasteboard.general.string = id
                }
                if editable {
                    Button("删除", systemImage: "trash", role: .destructive) { confirming = true }
                        .disabled(!canDelete)
                }
            } header: {
                Text(verbatim: title)
            }
            if available, store.child == nil, store.scope.service is any SessionGitServing {
                Button("工作目录", systemImage: "arrow.triangle.branch") { overview = true }
                    .disabled(!ready)
            }
            Section { commands() }
        } label: {
            label()
        }
        .accessibilityLabel("更多")
        .disabled(working || savingTitle)
        .task(id: editable && phase == .active ? store.refreshID : nil) {
            if editable && phase == .active { await loadActions() }
        }
        .sheet(isPresented: $overview) {
            SessionCheckoutOverview(store: store, id: id).presentationDetents([.medium, .large])
        }
        .alert("重命名会话", isPresented: $renaming) {
            TextField("会话名称", text: $proposedTitle)
                .accessibilityIdentifier("session.rename.title")
            Button("取消", role: .cancel) {}
            Button("保存") { rename() }
                .disabled(!canRename)
        }
        .alert("删除会话？", isPresented: $confirming) {
            Button("删除", role: .destructive) { change(.delete) }
            Button("取消", role: .cancel) {}
        } message: {
            Text(verbatim: title + " · " + store.scope.computerName)
                + Text("\n") + Text("此操作会永久删除会话和历史记录，无法撤销。")
        }
        .alert("会话已删除，未能清除本机草稿。", isPresented: $cleanupFailed) {
            Button("关闭") { deleted() }
        }
        .alert(Text(LocalizedStringKey(failure ?? "")), isPresented: Binding(
            get: { failure != nil }, set: { if !$0 { failure = nil } }
        )) { Button("关闭", role: .cancel) {} }
    }

    private var newTitle: String {
        proposedTitle.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var canRename: Bool {
        editable && !working && !savingTitle && !newTitle.isEmpty && newTitle != "Untitled Session" && newTitle != title
    }

    private func rename() {
        guard canRename else { return }
        let name = newTitle
        savingTitle = true
        Task { @MainActor in
            defer { savingTitle = false }
            do {
                try await store.renameSession(name, id: id)
            } catch {
                guard editable else { return }
                failure = store.scope.explain(error, fallback: "未能确认会话变更，请刷新后核对。")
            }
        }
    }

    private var canDelete: Bool {
        pinned != nil && !store.sending && !store.interrupting && !store.approval.submitting
    }

    private func loadActions() async {
        guard editable, !working, let manager = store.scope.management else { return }
        let originalTitle = store.title
        do {
            let value = try await manager.actions(sessionID: id, projectID: store.projectID)
            guard !Task.isCancelled, editable, !working else { return }
            pinned = value.pinned
            if !savingTitle, store.title == originalTitle {
                store.syncTitle(value.title, id: id)
            }
            store.canFork = value.canFork
            readFailed = false
        } catch {
            guard !Task.isCancelled, editable, !working else { return }
            pinned = nil
            store.canFork = false
            readFailed = true
            _ = store.scope.explain(error, fallback: "未能读取置顶状态")
        }
    }

    private func change(_ change: SessionChange) {
        guard editable, !working, let manager = store.scope.management else { return }
        working = true
        Task { @MainActor in
            defer { working = false }
            guard editable else { return }
            do {
                switch change {
                case .pin(let value):
                    try await manager.setPinned(value, sessionID: id)
                    pinned = value
                case .delete:
                    guard canDelete else { return }
                    try await manager.deleteSession(sessionID: id)
                    guard store.sessionID == id, store.scope.drafts.isCurrent else { return }
                    do { try store.clearDeletedSessionDraft(id) }
                    catch { cleanupFailed = true; return }
                    deleted()
                }
            } catch {
                guard editable else { return }
                failure = store.scope.explain(error, fallback: "未能确认会话变更，请刷新后核对。")
            }
        }
    }
}

private struct SessionCheckoutOverview: View {
    let store: ConversationStore
    let id: String
    @Environment(\.dismiss) private var dismiss
    @State private var checkout: SessionCheckout?
    @State private var loading = true
    @State private var readError: String?

    var body: some View {
        NavigationStack {
            List {
                if let project = store.project { Text(verbatim: project.name) }
                if loading {
                    ProgressView()
                } else if let readError {
                    Text(LocalizedStringKey(readError))
                    Button("重试") { Task { await loadCheckout() } }
                } else if let checkout {
                    if let ref = checkout.currentBranch {
                        Text(verbatim: ref.hasPrefix("refs/heads/") ? String(ref.dropFirst(11)) : ref)
                    } else { Text("分离的 HEAD") }
                    Text(verbatim: checkout.root).font(.callout.monospaced())
                } else if let project = store.project {
                    Text(verbatim: project.directory).font(.callout.monospaced())
                } else {
                    Text("没有可用的 Git 信息。")
                }
            }
            .textSelection(.enabled)
            .navigationTitle("工作目录").navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("完成") { dismiss() } }
            .task { await loadCheckout() }
        }
    }

    private func loadCheckout() async {
        guard let service = store.scope.service as? any SessionGitServing else { return }
        loading = true
        defer { loading = false }
        do {
            let value = try await service.sessionCheckout(sessionID: id)
            guard !Task.isCancelled, store.scope.drafts.isCurrent, store.sessionID == id else { return }
            checkout = value
            readError = nil
        } catch {
            readError = store.scope.explain(error, fallback: "无法读取 Git 分支。")
        }
    }
}
#endif

import TalosModels

struct GitSelection {
    let context: SessionCheckout
    let placement: SessionGitPlacement?

    var worktree: Bool {
        if case .createWorktree = placement { return true }
        return false
    }

    var selectedRef: String? {
        switch placement {
        case .checkoutBranch(let name): return "refs/heads/" + name
        case .createBranch(_, let base), .createWorktree(let base): return base ?? context.currentBranch
        case nil: return context.currentBranch
        }
    }

    var selected: SessionCheckout.Branch? { context.branches.first { $0.fullRef == selectedRef } }

    var label: String? {
        if case .createBranch(let name, _) = placement { return name }
        return selected?.name
    }

    func toggle() -> SessionGitPlacement? {
        if worktree { return local(selected) }
        return .createWorktree(baseRef: selectedRef == context.currentBranch ? nil : selectedRef)
    }

    func choose(_ branch: SessionCheckout.Branch?) -> SessionGitPlacement? {
        worktree ? .createWorktree(baseRef: branch?.fullRef) : local(branch)
    }

    private func local(_ branch: SessionCheckout.Branch?) -> SessionGitPlacement? {
        guard let branch, branch.local, branch.fullRef != context.currentBranch else { return nil }
        return .checkoutBranch(name: branch.name)
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

struct SessionGitSettings: View {
    let store: ConversationStore
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    @State private var showing = false

    var body: some View {
        if store.creating, let project = store.project, project.available {
            ZStack {
                if let checkout = store.checkout {
                    let selection = GitSelection(context: checkout, placement: store.draft.gitPlacement)
                    Button { showing = true } label: {
                        let icon = selection.worktree ? "arrow.triangle.branch" : "arrow.triangle.pull"
                        ViewThatFits(in: .horizontal) {
                            if let label = selection.label {
                                HStack(spacing: 4) {
                                    Image(systemName: icon)
                                    Text(verbatim: label).lineLimit(1).truncationMode(.middle).frame(maxWidth: 92, alignment: .leading)
                                }
                            }
                            Image(systemName: icon)
                        }.frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel("Git 设置")
                    .accessibilityValue(Text(verbatim: selection.label ?? "HEAD"))
                    .accessibilityIdentifier("session.git")
                    .sheet(isPresented: $showing) {
                        GitOptions(context: checkout, store: store)
                            .presentationDetents([.fraction(0.75), .large])
                    }
                } else if store.checkoutFailure != nil || store.draft.gitPlacement != nil {
                    Menu {
                        Text(LocalizedStringKey(store.checkoutFailure ?? "无法读取 Git 分支。"))
                        Button("重试") { Task { await store.loadProjectCheckout() } }
                        if store.draft.gitPlacement != nil {
                            Button("使用当前工作目录") { store.selectPlacement(nil) }
                        }
                    } label: {
                        Label("Git 设置", systemImage: "exclamationmark.triangle")
                            .foregroundStyle(TalosPalette.gold).frame(minHeight: 44)
                    }
                }
            }
            .disabled(store.sending || !ready)
            .task(id: ready && phase == .active ? project.id : nil) {
                if ready && phase == .active { await store.loadProjectCheckout() }
            }
        }
    }
}

private struct GitOptions: View {
    let context: SessionCheckout
    let store: ConversationStore
    private var selection: GitSelection { GitSelection(context: context, placement: store.draft.gitPlacement) }
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var name = ""
    @State private var naming = false

    private var branches: [SessionCheckout.Branch] {
        let search = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return selection.context.branches.filter {
            (selection.worktree || $0.local) && (search.isEmpty || $0.name.localizedCaseInsensitiveContains(search))
        }
    }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Toggle("新建工作树", isOn: Binding(get: { selection.worktree },
                        set: { _ in store.selectPlacement(selection.toggle()) }))
                    if !selection.worktree {
                        Button("新建分支", systemImage: "plus") {
                            if case .createBranch(let current, _) = selection.placement { name = current }
                            naming = true
                        }
                    }
                } footer: {
                    Text(verbatim: selection.context.root).textSelection(.enabled)
                }
                Section("分支") {
                    if query.isEmpty && selection.context.currentBranch == nil {
                        branchRow(nil)
                    }
                    ForEach(branches, id: \.fullRef) { branch in branchRow(branch) }
                    if branches.isEmpty { Text("没有匹配的分支").foregroundStyle(.secondary) }
                }
            }
            .navigationTitle("Git 设置").navigationBarTitleDisplayMode(.inline)
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "搜索分支")
            .toolbar { Button("完成") { dismiss() } }
            .alert("新建分支", isPresented: $naming) {
                TextField("分支名称", text: $name).autocorrectionDisabled().textInputAutocapitalization(.never)
                Button("取消", role: .cancel) {}
                Button("选择分支") {
                    store.selectPlacement(.createBranch(name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                                                        baseRef: selection.selectedRef))
                    dismiss()
                }.disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            } message: {
                Text(verbatim: selection.selectedRef ?? "HEAD")
            }
        }
    }

    private func branchRow(_ branch: SessionCheckout.Branch?) -> some View {
        Button {
            store.selectPlacement(selection.choose(branch))
            dismiss()
        } label: {
            HStack {
                if let branch { Text(verbatim: branch.name) } else { Text("当前工作目录") }
                Spacer()
                if selection.selectedRef == branch?.fullRef { Image(systemName: "checkmark") }
            }
        }
        .accessibilityIdentifier("session.branch." + (branch?.name ?? "HEAD"))
    }
}
#endif

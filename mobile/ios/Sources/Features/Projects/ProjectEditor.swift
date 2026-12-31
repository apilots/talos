#if os(iOS)
import TalosModels
import SwiftUI
import TalosUI

@MainActor
package struct ProjectEditor: View {
    let store: ProjectStore
    let project: SessionProject?
    let onSaved: () -> Void
    @State private var name: String
    @State private var directory = ""
    @Environment(\.dismiss) private var dismiss

    package init(store: ProjectStore, project: SessionProject?, onSaved: @escaping () -> Void) {
        self.store = store
        self.project = project
        self.onSaved = onSaved
        _name = State(initialValue: project?.name ?? "")
    }

    package var body: some View {
        NavigationStack {
            Form {
                Section {
                    Label(store.computerName, systemImage: "laptopcomputer").foregroundStyle(TalosPalette.muted)
                    if let project {
                        Text(verbatim: project.directory).foregroundStyle(.secondary).textSelection(.enabled)
                    } else {
                        TextField("电脑上的目录绝对路径", text: $directory, axis: .vertical)
                            .textInputAutocapitalization(.never).autocorrectionDisabled()
                            .accessibilityIdentifier("projects.directory")
                        if let browser = store.browser {
                            NavigationLink("浏览电脑目录") {
                                ProjectFolderBrowser(browser: browser, choose: { directory = $0 })
                            }
                        }
                    }
                    TextField(project == nil ? "项目名称（默认使用目录名）" : "项目名称", text: $name)
                        .accessibilityIdentifier("projects.name")
                } footer: {
                    if project == nil { Text("添加前会在这台电脑上检查目录是否存在并且可读取。") }
                }
                .listRowBackground(TalosPalette.light)
                .disabled(store.saving)
                if store.saving {
                    ProgressView("正在处理…")
                } else if let failure = store.editFailure {
                    Text(LocalizedStringKey(failure)).foregroundStyle(.secondary)
                } else if !store.ready {
                    Text("电脑已断开连接。")
                }
            }
            .scrollContentBackground(.hidden)
            .background(TalosPalette.panel)
            .navigationTitle(project == nil ? "添加项目" : "重命名项目")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }.disabled(store.saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("保存") {
                        Task {
                            if await store.save(project: project, name: name, directory: directory) { onSaved() }
                        }
                    }
                    .disabled(!canSave)
                }
            }
        }
        .interactiveDismissDisabled(store.saving)
    }

    private var canSave: Bool {
        guard store.canEdit else { return false }
        if let project {
            let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
            return !title.isEmpty && title != project.name
        }
        return !directory.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}
#endif

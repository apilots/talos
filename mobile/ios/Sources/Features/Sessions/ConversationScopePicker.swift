#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

private struct ConnectionDetailsKey: EnvironmentKey {
    static let defaultValue: () -> Void = {}
}

extension EnvironmentValues {
    var showConnectionDetails: () -> Void {
        get { self[ConnectionDetailsKey.self] }
        set { self[ConnectionDetailsKey.self] = newValue }
    }
}

@MainActor
struct ConversationScopePicker: View {
    let store: ConversationStore
    let replace: (ConversationStore) -> Void
    @State private var projects: [SessionProject]?
    @State private var failure: String?
    @State private var revision = 0
    @Environment(\.dismiss) private var dismiss
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase

    var body: some View {
        NavigationStack {
            List {
                Section {
                    option(nil)
                    if let projects {
                        ForEach(projects) { project in option(project) }
                    } else if let failure {
                        Text(LocalizedStringKey(failure))
                        Button("重试") { revision += 1 }
                    } else {
                        ProgressView()
                    }
                } header: {
                    Text(verbatim: store.scope.computerName)
                } footer: {
                    Text("各范围的草稿和附件分别保存。")
                }
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .background(TalosPalette.panel.ignoresSafeArea())
            .disabled(!ready || phase != .active)
            .navigationTitle("选择会话范围")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("关闭") { dismiss() } }
        }
        .presentationDetents([.medium, .large])
        .presentationBackground(TalosPalette.panel).presentationCornerRadius(30)
        .task(id: ready && phase == .active ? revision : nil) {
            guard ready, phase == .active else { return }
            failure = nil
            do {
                let values = try await store.scope.service.projects()
                guard !Task.isCancelled, store.scope.drafts.isCurrent else { return }
                projects = values
            } catch {
                guard !Task.isCancelled, store.scope.drafts.isCurrent else { return }
                failure = store.scope.explain(error, fallback: "无法读取项目列表。")
            }
        }
    }

    private func option(_ project: SessionProject?) -> some View {
        Button {
            if project?.id != store.projectID {
                guard let next = store.switching(to: project) else { dismiss(); return }
                replace(next)
            }
            dismiss()
        } label: {
            HStack(spacing: 12) {
                Image(systemName: project == nil ? "bubble.left" : "folder")
                VStack(alignment: .leading) {
                    if let project {
                        Text(verbatim: project.name)
                        Text(verbatim: project.directory).font(.caption).foregroundStyle(.secondary)
                    } else {
                        Text("普通会话")
                    }
                }
                Spacer()
                if project?.id == store.projectID {
                    Image(systemName: "checkmark").foregroundStyle(TalosPalette.blue)
                }
            }
            .font(.callout.weight(.medium))
            .foregroundStyle(TalosPalette.ink)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .listRowBackground(Color.clear).listRowSeparatorTint(TalosPalette.line)
        .disabled(project?.available == false)
        .accessibilityAddTraits(project?.id == store.projectID ? .isSelected : [])
    }
}
#endif

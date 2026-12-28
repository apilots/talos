#if os(iOS)
import TalosModels
import TalosUI
import SwiftUI

@MainActor
package struct ProjectShortcuts<Destination: View>: View {
    private let store: ProjectStore
    private let destination: (SessionProject) -> Destination

    package init(store: ProjectStore, @ViewBuilder destination: @escaping (SessionProject) -> Destination) {
        self.store = store
        self.destination = destination
    }

    package var body: some View {
        NavigationLink {
            ProjectDirectory(store: store, destination: destination)
        } label: {
            HStack {
                Text("常用项目").fontWeight(.medium)
                Spacer()
                Text("全部")
            }
            .font(.subheadline)
            .foregroundStyle(TalosPalette.muted)
            .frame(minHeight: 44)
        }
        .accessibilityLabel("全部项目")
        ProjectStatus(store: store)
        ForEach(store.shortcuts) { project in
            NavigationLink { destination(project) } label: {
                projectLabel(project).frame(minHeight: 49)
            }
            .buttonStyle(.plain)
        }
    }
}

@MainActor
package struct ProjectDirectory<Destination: View>: View {
    private let store: ProjectStore
    private let destination: (SessionProject) -> Destination
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var search = ""
    @State private var editing: Edit?

    private struct Edit: Identifiable {
        let id = UUID()
        let project: SessionProject?
    }

    package init(store: ProjectStore, @ViewBuilder destination: @escaping (SessionProject) -> Destination) {
        self.store = store
        self.destination = destination
    }

    package var body: some View {
        let matches = store.matches(search)
        List {
            Section {
                ProjectStatus(store: store)
                ForEach(matches) { project in
                    NavigationLink { destination(project) } label: {
                        HStack(spacing: 12) {
                            Image(systemName: "folder").font(.title3).foregroundStyle(TalosPalette.dim)
                                .frame(width: 42, height: 42)
                                .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 14))
                            VStack(alignment: .leading, spacing: 3) {
                                Text(verbatim: project.name).font(.callout.weight(.medium))
                                Text(verbatim: project.directory)
                                    .font(.footnote).foregroundStyle(TalosPalette.muted)
                                    .lineLimit(typeSize.isAccessibilitySize ? nil : 2).truncationMode(.middle)
                                if typeSize.isAccessibilitySize { status(project) }
                            }.frame(maxWidth: .infinity, alignment: .leading)
                            if !typeSize.isAccessibilitySize { status(project).layoutPriority(1) }
                        }.frame(minHeight: 77)
                    }
                    .swipeActions {
                        Button("重命名") { edit(project) }
                            .disabled(!store.canEdit || !project.available)
                    }
                    .contextMenu {
                        Button("重命名", systemImage: "pencil") { edit(project) }
                            .disabled(!store.canEdit || !project.available)
                    }
                }
                if matches.isEmpty && store.canEdit {
                    if search.isEmpty {
                        ContentUnavailableView("暂无项目", systemImage: "folder",
                            description: Text("点右上角加号，添加电脑上的已有目录。"))
                    } else {
                        ContentUnavailableView.search(text: search)
                    }
                }
            } header: {
                if !matches.isEmpty {
                    Text("我的项目").textCase(nil).font(.footnote.weight(.medium)).foregroundStyle(TalosPalette.muted)
                }
            }
            .listRowBackground(TalosPalette.base)
            .listRowSeparator(.hidden)
            .listRowInsets(EdgeInsets(top: 0, leading: 21, bottom: 0, trailing: 21))
        }
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
        .scrollDismissesKeyboard(.interactively)
        .safeAreaInset(edge: .top, spacing: 0) {
            HStack(spacing: 9) {
                Image(systemName: "magnifyingglass").foregroundStyle(TalosPalette.muted)
                TextField("搜索项目或目录", text: $search)
                    .autocorrectionDisabled().textInputAutocapitalization(.never)
                if !search.isEmpty {
                    Button { search = "" } label: {
                        Image(systemName: "xmark.circle.fill").frame(width: 44, height: 44)
                    }.accessibilityLabel("清除搜索").foregroundStyle(TalosPalette.muted)
                }
            }
            .padding(.leading, 14).frame(minHeight: 44)
            .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 16))
            .padding(.horizontal, 21).padding(.vertical, 6).background(TalosPalette.base)
        }
        .background(TalosPalette.base)
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await store.load() }
        .task(id: store.ready) {
            if store.ready { await store.load() }
        }
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 2) {
                    Text("项目").font(.headline)
                    HStack(spacing: 5) {
                        Circle().fill(store.ready ? TalosPalette.green : TalosPalette.muted)
                            .frame(width: 6, height: 6).accessibilityHidden(true)
                        Text(verbatim: store.computerName).font(.caption).foregroundStyle(TalosPalette.muted).lineLimit(1)
                    }
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button("添加项目", systemImage: "plus") { edit(nil) }
                    .accessibilityIdentifier("projects.add").disabled(!store.canEdit)
            }
        }
        .sheet(item: $editing) { edit in
            ProjectEditor(store: store, project: edit.project) {
                search = ""
                editing = nil
            }
        }
    }

    private func status(_ project: SessionProject) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            if !project.available { Text("不可用") }
            Text("\(project.sessionCount) 个会话")
        }.font(.footnote).foregroundStyle(TalosPalette.muted)
    }

    private func edit(_ project: SessionProject?) {
        store.beginEditing()
        editing = Edit(project: project)
    }
}

@MainActor
private struct ProjectStatus: View {
    let store: ProjectStore

    var body: some View {
        if !store.ready {
            Text("等待电脑重新连接，只能查看已加载的项目。").foregroundStyle(.secondary)
        } else if store.loading {
            ProgressView("正在获取项目…").frame(minHeight: 44)
        } else if let failure = store.failure {
            HStack {
                Text(LocalizedStringKey(failure)).foregroundStyle(.secondary)
                Button("重试") { Task { await store.load() } }.frame(minHeight: 44)
            }
        }
    }
}

@MainActor
private func projectLabel(_ project: SessionProject) -> some View {
    HStack(spacing: 10) {
        Image(systemName: "folder")
        Text(verbatim: project.name).lineLimit(1).truncationMode(.middle)
        Spacer()
        if !project.available { Text("不可用").font(.caption).foregroundStyle(.secondary) }
        Text(project.sessionCount, format: .number).font(.subheadline).foregroundStyle(.secondary)
    }
}

@MainActor
package struct ProjectDetail<Rows: View, Compose: View>: View {
    private let project: SessionProject
    private let computerName: String
    private let rows: Rows
    private let compose: () -> Compose

    package init(project: SessionProject, computerName: String, @ViewBuilder rows: () -> Rows,
                 @ViewBuilder compose: @escaping () -> Compose) {
        self.project = project
        self.computerName = computerName
        self.rows = rows()
        self.compose = compose
    }

    package var body: some View {
        SessionList {
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: project.name).font(.title.bold())
                Text(verbatim: project.directory)
                    .font(.subheadline).foregroundStyle(TalosPalette.muted).textSelection(.enabled)
            }
            .padding(.top, 14).padding(.bottom, 18)
            rows
        }
        .navigationTitle(computerName)
        .navigationBarTitleDisplayMode(.inline)
        .safeAreaInset(edge: .bottom) {
            if project.available {
                NavigationLink { compose() } label: {
                    Label("在 \(project.name) 中新建会话", systemImage: "plus")
                        .lineLimit(2).font(.subheadline.weight(.medium))
                        .padding(.horizontal, 18).frame(maxWidth: .infinity, minHeight: 51, alignment: .leading)
                        .foregroundStyle(TalosPalette.ink)
                        .background(TalosPalette.light, in: Capsule())
                }
                .accessibilityIdentifier("projects.compose")
                .padding(.horizontal, 20).padding(.bottom, 8)
            } else {
                Text("项目目录不可用，请在电脑上检查。").font(.callout)
                    .padding().frame(maxWidth: .infinity, alignment: .leading)
                    .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 16))
                    .padding(.horizontal, 20).padding(.bottom, 8)
            }
        }
    }
}
#endif

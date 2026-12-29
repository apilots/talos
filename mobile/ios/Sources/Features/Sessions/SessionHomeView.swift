#if os(iOS)
import WorkspaceFeature
import AutomationFeature
import ProjectsFeature
import SessionStorage
import TalosModels
import TalosUI
import SwiftUI

@MainActor
public struct SessionHomeView: View {
    @State private var store: SessionListStore
    @State private var selectedSession: SessionRoute?
    @State private var searching = false
    @State private var showingAgents = false
    @State private var visitedAgents = false
    @State private var searchingAgents = false
    @State private var combined = false
    @State private var otherStores: [String: SessionListStore] = [:]
    @State private var showingGrid = false
    @State private var showingComputers = false
    @State private var queued: WorkspaceAction?
    @State private var pendingOwner: WorkspaceAction?
    @State private var destination: WorkspaceAction?
    @State private var target: SessionListStore?
    private let computers: HomeComputers?
    @State private var agentSearch = ""
    @FocusState private var searchFocused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    private let initials: String
    private let onSelectComputer: () -> Void
    private let onAccount: () -> Void

    public init(
        service: any SessionServing, management: (any SessionManaging)? = nil, drafts: SessionDraftStore, displayName: String,
        initials: String, onSelectComputer: @escaping () -> Void, onAccount: @escaping () -> Void,
        onUnauthorized: @escaping () -> Void, onUnavailable: @escaping () -> Void,
        computers: HomeComputers? = nil
    ) {
        let scope = SessionScope(service: service, drafts: drafts, computerName: displayName,
                                 onUnauthorized: onUnauthorized, onUnavailable: onUnavailable, management: management)
        _store = State(initialValue: SessionListStore(scope: scope))
        self.computers = computers
        self.initials = initials
        self.onSelectComputer = onSelectComputer
        self.onAccount = onAccount
    }

    private var connected: Bool { ready && phase != .background }
    private var hostOnline: Bool { connected && computers?.failed != true }
    private var activeSearch: Bool { showingAgents ? searchingAgents : searching }
    private var sources: [SessionListStore] {
        guard combined, let computers else { return [store] }
        return computers.entries.filter(\.available).compactMap { entry in
            entry.id == computers.current.id ? store : otherStores[entry.id]
        }
    }

    public var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                topBar
                if activeSearch { searchField }
                ZStack {
                    sessionList
                        .opacity(showingAgents ? 0 : 1)
                        .allowsHitTesting(!showingAgents)
                        .accessibilityHidden(showingAgents)
                    if visitedAgents {
                        agents
                            .opacity(showingAgents ? 1 : 0)
                            .allowsHitTesting(showingAgents)
                            .accessibilityHidden(!showingAgents)
                    }
                }
                .safeAreaInset(edge: .bottom, spacing: 0) {
                    dock {
                        searchFocused = false
                        if showingAgents { showingAgents = false }
                        else {
                            searching = false
                            for source in sources { source.search = ""; source.filter = .recent }
                            homeReset += 1
                        }
                    }
                }
            }
            .background(TalosPalette.base.ignoresSafeArea())
            .toolbar(.hidden, for: .navigationBar)
            .navigationDestination(item: $destination) { action in
                workspaceDestination(action, source: target ?? store)
                    .toolbar(action == .compose ? .hidden : .visible, for: .navigationBar)
            }
            .sheet(isPresented: $showingGrid, onDismiss: finishSelection) {
                WorkspaceTools { action in
                    queued = action
                    showingGrid = false
                }
            }
            .sheet(isPresented: $showingComputers, onDismiss: finishSelection) {
                if let computers {
                    ComputerPicker(computers: computers.entries,
                                   currentID: combined ? nil : computers.current.id,
                                   forAction: pendingOwner != nil,
                                   refreshing: computers.refreshing, failed: computers.failed,
                                   refresh: computers.refresh,
                                   connection: { queued = .connection; showingComputers = false },
                                   choose: choose)
                }
            }
            .onChange(of: computers?.entries, initial: true) { _, _ in reconcile() }
            .onChange(of: combined) { _, _ in reconcile() }
            .onChange(of: connected, initial: true) { _, active in
                for source in sources {
                    source.projectStore.setReady(active)
                    if !active { source.cancelSearch() }
                }
            }
        }
        .onDisappear { for source in sources { source.cancelSearch() } }
        .environment(\.showConnectionDetails, computers?.connection ?? onSelectComputer)
    }

    private func displayName(for source: SessionListStore) -> String {
        guard let computers else { return source.scope.computerName }
        let id = source === store ? computers.current.id : otherStores.first { $0.value === source }?.key
        guard let owner = computers.entries.first(where: { $0.id == id }) else { return source.scope.computerName }
        return ComputerChoices(entries: computers.entries).label(for: owner)
    }

    private func reconcile() {
        let online = Set(computers?.entries.filter(\.available).map(\.id) ?? [])
        for (id, source) in otherStores where !combined || !online.contains(id) {
            source.cancelSearch()
            source.projectStore.setReady(false)
            otherStores.removeValue(forKey: id)
        }
        guard combined, let computers else { return }
        for entry in computers.entries where entry.available && entry.id != computers.current.id && otherStores[entry.id] == nil {
            let (service, drafts) = computers.build(entry)
            let scope = SessionScope(service: service, drafts: drafts, computerName: entry.name,
                                     onUnauthorized: store.scope.onUnauthorized, onUnavailable: computers.refresh,
                                     management: computers.management(entry))
            let source = SessionListStore(scope: scope)
            source.search = store.search
            source.filter = store.filter
            source.projectStore.setReady(connected)
            otherStores[entry.id] = source
        }
    }

    private func pickComputer(for action: WorkspaceAction? = nil) {
        guard let computers else { onSelectComputer(); return }
        pendingOwner = action
        computers.refresh()
        showingComputers = true
    }

    private func choose(_ choice: Computer?) {
        guard let computers else { return }
        if let choice {
            let choices = ComputerChoices(entries: computers.entries)
            guard let owner = choices.destination(id: choice.id, refreshing: computers.refreshing,
                                                  failed: computers.failed) else { return }
            if let action = pendingOwner {
                reconcile()
                guard let source = owner.id == computers.current.id ? store : otherStores[owner.id] else { return }
                target = source
                queued = action
            } else {
                combined = false
                computers.select(owner)
            }
        } else if pendingOwner == nil {
            combined = true
        }
        showingComputers = false
    }

    private func finishSelection() {
        let action = queued
        let pickedOwner = pendingOwner != nil
        queued = nil
        pendingOwner = nil
        guard let action else { return }
        if pickedOwner && action != .connection {
            destination = action
        } else {
            open(action)
        }
    }

    private func open(_ action: WorkspaceAction) {
        switch action {
        case .settings: computers?.settings()
        case .connection: computers?.connection()
        case .computers: pickComputer()
        default:
            if combined {
                pickComputer(for: action)
            } else {
                target = store
                destination = action
            }
        }
    }

    @ViewBuilder private var agents: some View {
        if combined {
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if computers?.failed == true {
                        Text("无法刷新电脑列表").foregroundStyle(TalosPalette.muted)
                        Button("重试") { computers?.refresh() }.frame(minHeight: 44)
                    } else {
                        ForEach(sources, id: \.selfID) { source in
                            Label(displayName(for: source), systemImage: "laptopcomputer")
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(TalosPalette.muted)
                                .padding(.horizontal, 22)
                                .accessibilityAddTraits(.isHeader)
                            AgentTeamsHome(scope: source.scope, search: agentSearch, embedded: true).padding(.horizontal, 22)
                        }
                        ForEach(computers?.entries.filter { !$0.available } ?? []) { computer in
                            Text("\(computer.name) 已离线")
                                .font(.footnote).foregroundStyle(TalosPalette.muted).padding(.horizontal, 22)
                        }
                    }
                }
            }
            .scrollDismissesKeyboard(.interactively)
        } else {
            AgentTeamsHome(scope: store.scope, search: agentSearch)
        }
    }

    @State private var homeReset = 0

    private var homeSections: Bool { store.filter == .recent && !searching && !combined }

    private var sessionList: some View {
        ScrollViewReader { proxy in
            SessionList {
                Color.clear.frame(height: 1).id("sessions.top")
                if !homeSections && (combined || store.filter != .recent || store.pinnedIDs.isEmpty) {
                    HStack {
                        Text(LocalizedStringKey(store.filter.rawValue))
                            .font(.subheadline.weight(.medium))
                            .accessibilityAddTraits(.isHeader)
                        Spacer()
                        if store.filter != .recent {
                            Button("清除筛选") { for source in sources { source.filter = .recent } }
                                .buttonStyle(.plain).font(.footnote).frame(minHeight: 44)
                        }
                    }
                    .foregroundStyle(TalosPalette.muted)
                    .frame(minHeight: 44)
                }
                if computers?.failed == true {
                    Text("无法刷新电脑列表").foregroundStyle(TalosPalette.muted)
                    Button("重试") { computers?.refresh() }.frame(minHeight: 44)
                }
                ForEach(sources, id: \.selfID) { source in
                    if combined {
                        Label(displayName(for: source), systemImage: "laptopcomputer")
                            .font(.subheadline.weight(.semibold)).padding(.vertical, 12)
                    }
                    SessionRows(selection: $selectedSession, store: source, showComputer: combined,
                                openProjects: homeSections ? { open(.projects) } : nil)
                }
                if combined, let computers, !computers.failed {
                    ForEach(computers.entries.filter { !$0.available }) { computer in
                        Text("\(computer.name) 已离线").foregroundStyle(TalosPalette.muted).font(.footnote)
                    }
                }
            }
            .navigationDestination(item: $selectedSession) { $0.destination }
            .task(id: connected ? sources.map(\.selfID) : []) {
                guard connected else { return }
                await withTaskGroup(of: Void.self) { group in
                    for source in sources {
                        group.addTask {
                            async let directory: Void = source.loadProjects()
                            await source.refreshResults()
                            await directory
                        }
                    }
                }
            }
            .refreshable {
                computers?.refresh()
                for source in sources {
                    async let directory: Void = source.loadProjects()
                    await source.reload()
                    await directory
                }
            }
            .onChange(of: homeReset) {
                withAnimation(reduceMotion ? nil : .default) { proxy.scrollTo("sessions.top", anchor: .top) }
            }
        }
    }

    private func tabIcon(_ symbol: String, selected: Bool) -> some View {
        Image(systemName: symbol)
            .font(.title3.weight(selected ? .medium : .regular))
            .foregroundStyle(selected ? TalosPalette.ink : TalosPalette.muted)
            .frame(width: 56, height: 44)
            .contentShape(Rectangle())
            .background {
                if selected {
                    Capsule().fill(TalosPalette.raised)
                        .shadow(color: .black.opacity(0.13), radius: 2.5, y: 1)
                }
            }
    }

    private func dock(home: @escaping () -> Void) -> some View {
        HStack {
            HStack(spacing: 2) {
                Button(action: home) {
                    tabIcon("house", selected: !showingAgents)
                }
                .accessibilityLabel("首页")
                .accessibilityIdentifier("sessions.home")
                .accessibilityHint(showingAgents ? "返回会话列表" : "清除搜索和筛选并返回顶部")
                .accessibilityAddTraits(showingAgents ? [] : .isSelected)
                Button {
                    visitedAgents = true
                    showingAgents = true
                    searchFocused = false
                } label: {
                    tabIcon("person.2", selected: showingAgents)
                }
                .accessibilityLabel("Agents")
                .accessibilityIdentifier("sessions.agents")
                .accessibilityAddTraits(showingAgents ? .isSelected : [])
                Button {
                    showingGrid = true
                } label: {
                    tabIcon("square.grid.2x2", selected: false)
                }
                .accessibilityLabel("工作区")
                .accessibilityIdentifier("sessions.tools")
            }
            .padding(5)
            .background(TalosPalette.light, in: Capsule())
            .overlay(Capsule().strokeBorder(TalosPalette.muted.opacity(0.14)))
            Spacer()
            if !showingAgents {
                Button {
                    open(.compose)
                } label: {
                    Image(systemName: SessionIcons.newChat)
                        .font(.title3.weight(.medium))
                        .foregroundStyle(TalosPalette.base)
                        .frame(width: 54, height: 54)
                        .background(TalosPalette.ink, in: Circle())
                }
                .accessibilityLabel("新建普通会话")
                .accessibilityIdentifier("sessions.compose")
            }
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 22)
        .padding(.top, 9)
        .background(TalosPalette.base.shadow(.drop(color: TalosPalette.base, radius: 9, y: -10)))
    }

    private var topBar: some View {
        HStack(spacing: 6) {
            Button(action: onAccount) {
                Text(verbatim: initials).font(.subheadline.bold()).tracking(-0.4)
                    .foregroundStyle(Color(red: 0.086, green: 0.235, blue: 0.224))
                    .lineLimit(1).minimumScaleFactor(0.65).frame(width: 34, height: 34)
                    .background(LinearGradient(colors: [
                        Color(red: 0.796, green: 0.969, blue: 0.902),
                        Color(red: 0.475, green: 0.757, blue: 0.765)
                    ], startPoint: .topLeading, endPoint: .bottomTrailing), in: Circle())
                    .frame(width: 44, height: 44)
            }
            .accessibilityLabel("个人账号")
            Button { pickComputer() } label: {
                HStack(spacing: 6) {
                    Image(systemName: hostOnline ? "laptopcomputer" : "exclamationmark.triangle")
                        .font(.body)
                        .overlay(alignment: .topTrailing) {
                            if hostOnline {
                                Circle().fill(TalosPalette.green).frame(width: 7, height: 7)
                                    .overlay(Circle().stroke(TalosPalette.light, lineWidth: 1.5))
                                    .offset(x: 1)
                            }
                        }
                    (combined ? Text("全部设备") : Text(verbatim: store.scope.computerName)).lineLimit(1).truncationMode(.middle)
                    Image(systemName: "chevron.down").font(.caption2).foregroundStyle(TalosPalette.muted)
                }
                .font(.subheadline.weight(.medium))
                .padding(.horizontal, 13).frame(minHeight: 38)
                .background(TalosPalette.light, in: Capsule())
                .frame(minHeight: 44)
            }
            .accessibilityLabel(combined ? Text("全部设备") : Text("切换电脑，当前为\(store.scope.computerName)"))
            .accessibilityValue(hostOnline ? "在线" : "未连接")
            .accessibilityIdentifier("sessions.computer")
            Spacer(minLength: 0)
            HStack(spacing: 0) {
                if !showingAgents {
                    Menu {
                        ForEach(SessionListStore.Filter.allCases, id: \.self) { filter in
                            Button { for source in sources { source.filter = filter } } label: {
                                if store.filter == filter { Label(LocalizedStringKey(filter.rawValue), systemImage: "checkmark") }
                                else { Text(LocalizedStringKey(filter.rawValue)) }
                            }
                        }
                    } label: {
                        Image(systemName: store.filter == .recent
                              ? "line.3.horizontal.decrease" : "line.3.horizontal.decrease.circle.fill")
                            .frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("筛选，当前为\(store.filter.rawValue)")
                }
                Button {
                    if showingAgents {
                        searchingAgents.toggle()
                        if !searchingAgents { agentSearch = "" }
                    } else {
                        searching.toggle()
                        if !searching { for source in sources { source.search = "" } }
                    }
                    searchFocused = activeSearch
                } label: {
                    Image(systemName: activeSearch ? "xmark" : "magnifyingglass").frame(width: 44, height: 44)
                }
                .accessibilityLabel(activeSearch ? "结束搜索" : (showingAgents ? "搜索团队或成员" : "搜索会话"))
            }
            .font(.title3)
            .background { Capsule().fill(TalosPalette.light).frame(height: 38) }
        }
        .buttonStyle(.plain)
        .foregroundStyle(TalosPalette.ink)
        .padding(.leading, 17).padding(.trailing, 18)
        .padding(.top, 7).padding(.bottom, 15)
    }

    private var searchField: some View {
        let query = Binding(get: { store.search }, set: { value in
            for source in sources { source.search = value }
        })
        return HStack {
            Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
            TextField(showingAgents ? "搜索团队或成员" : "搜索会话、项目或电脑", text: showingAgents ? $agentSearch : query)
                .focused($searchFocused)
                .submitLabel(.search)
                .onSubmit {
                    if !showingAgents { for source in sources { source.searchMessages() } }
                }
        }
        .padding(.horizontal, 14).frame(minHeight: 44)
        .background(TalosPalette.light, in: Capsule())
        .padding(.horizontal, 20).padding(.top, 8)
    }

    @ViewBuilder private func workspaceDestination(_ action: WorkspaceAction, source: SessionListStore) -> some View {
        let scope = source.scope
        switch action {
        case .compose:
            SessionConversationView(scope: scope, session: nil)
        case .projects:
            ProjectDirectory(store: source.projectStore) { project in
                ProjectSessions(scope: scope, project: project)
            }
        case .files:
            FilesBrowser(scope: scope)
        case .plugins, .memory:
            if let service = scope.service as? any WorkspaceServing {
                if action == .plugins {
                    PluginListView(service: service, computer: scope.computerName)
                } else {
                    MemoryListView(service: service, computer: scope.computerName)
                }
            }
        case .automation:
            AutomationList(service: scope.service, ready: connected, computer: scope.computerName) { id in
                AutomationSource(store: source, sessionID: id)
            }
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    Menu {
                        NavigationLink("新建目标") {
                            SessionConversationView(scope: scope, session: nil, initialMode: .goal)
                        }
                        NavigationLink("新建循环") {
                            SessionConversationView(scope: scope, session: nil, initialMode: .loop)
                        }
                    } label: { Image(systemName: "plus") }
                    .accessibilityLabel("新建自动化")
                    .disabled(!connected)
                }
            }
        default: EmptyView()
        }
    }
}

private extension SessionListStore {
    var selfID: ObjectIdentifier { ObjectIdentifier(self) }
}

/// A task may point outside the current Home page. Resolve its actual owner before opening a draft.
@MainActor
struct AutomationSource: View {
    let store: SessionListStore
    let sessionID: String
    @State private var session: SessionSummary?
    @State private var failure: String?
    @State private var retry = 0
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase

    var body: some View {
        Group {
            if let session {
                SessionConversationView(scope: store.scope, session: session, project: store.owner(of: session))
            } else if let failure {
                VStack {
                    Text(LocalizedStringKey(failure))
                    Button("重试") { retry += 1 }
                }
            } else {
                ProgressView()
            }
        }
        .task(id: ready && phase != .background ? retry : nil) {
            guard ready, phase != .background, session == nil else { return }
            failure = nil
            do {
                let source = try await store.scope.service.session(id: sessionID)
                guard source.id == sessionID else { throw ServiceError.invalidResponse }
                if source.projectID != nil { await store.loadProjects() }
                guard !Task.isCancelled, store.scope.drafts.isCurrent else { return }
                session = source
            } catch {
                guard !Task.isCancelled else { return }
                failure = store.scope.explain(error, fallback: "无法打开来源会话。")
            }
        }
    }
}

@MainActor
struct ProjectSessions: View {
    @State private var store: SessionListStore
    @State private var selectedSession: SessionRoute?
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    @Environment(\.showConnectionDetails) private var showConnectionDetails
    @State private var editing = false
    @State private var searching = false
    @State private var switching = false
    private let initial: SessionProject
    private var project: SessionProject { store.project ?? initial }

    init(scope: SessionScope, project: SessionProject) {
        self.initial = project
        _store = State(initialValue: SessionListStore(scope: scope, project: project))
    }

    var body: some View {
        ProjectDetail(project: project, computerName: store.scope.computerName) {
            if let failure = store.projectStore.failure {
                Text(LocalizedStringKey(failure)).font(.footnote)
                Button("重试") { Task { await store.projectStore.load() } }
            }
            SessionRows(selection: $selectedSession, store: store)
        } compose: {
            SessionConversationView(scope: store.scope, session: nil, project: project)
        }
        .navigationDestination(item: $selectedSession) { $0.destination }
        .toolbar(.visible, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button("重命名项目", systemImage: "pencil") {
                        store.projectStore.beginEditing()
                        editing = true
                    }
                    .disabled(!project.available || !store.projectStore.canEdit || !store.projects.contains(project))
                    Button("搜索全部会话", systemImage: "magnifyingglass") { searching = true }
                    Button("切换项目", systemImage: "folder") { switching = true }
                    Button(action: showConnectionDetails) {
                        Label(store.scope.computerName, systemImage: "laptopcomputer")
                    }
                } label: { Image(systemName: "ellipsis") }
                .accessibilityLabel("项目操作")
            }
        }
        .sheet(isPresented: $editing) {
            ProjectEditor(store: store.projectStore, project: project) { editing = false }
        }
        .navigationDestination(isPresented: $searching) {
            AllSessionSearch(scope: store.scope)
        }
        .navigationDestination(isPresented: $switching) {
            ProjectDirectory(store: store.projectStore) { item in
                ProjectSessions(scope: store.scope, project: item)
            }
        }
        .refreshable {
            await store.projectStore.load()
            await store.reload()
        }
        .task(id: ready && phase != .background) {
            let connected = ready && phase != .background
            store.projectStore.setReady(connected)
            if connected {
                async let directory: Void = store.projectStore.load()
                await store.reload()
                await directory
            }
        }
    }
}

@MainActor
private struct AllSessionSearch: View {
    @State private var store: SessionListStore
    @State private var selectedSession: SessionRoute?
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase

    init(scope: SessionScope) {
        _store = State(initialValue: SessionListStore(scope: scope))
    }

    var body: some View {
        SessionList {
            SessionRows(selection: $selectedSession, store: store, showComputer: true)
        }
        .navigationDestination(item: $selectedSession) { $0.destination }
        .navigationTitle("搜索全部会话")
        .searchable(text: $store.search, placement: .navigationBarDrawer(displayMode: .always),
                    prompt: "搜索会话、项目或电脑")
        .onSubmit(of: .search) { store.searchMessages() }
        .task(id: ready && phase != .background) {
            guard ready, phase != .background else { store.cancelSearch(); return }
            await store.loadProjects()
            await store.refreshResults()
        }
        .onDisappear { store.cancelSearch() }
    }
}

/// Keep the route above the lazy List, including when a pinned row changes sections.
private struct SessionRoute: Hashable {
    let source: SessionListStore
    let session: SessionSummary
    let project: SessionProject?

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.source === rhs.source && lhs.session.id == rhs.session.id
    }

    func hash(into hasher: inout Hasher) {
        hasher.combine(ObjectIdentifier(source))
        hasher.combine(session.id)
    }

    @MainActor var destination: some View {
        SessionConversationView(scope: source.scope, session: session, project: project)
    }
}

@MainActor
private struct SessionRows: View {
    @Binding var selection: SessionRoute?
    @Environment(\.locale) private var locale
    let store: SessionListStore

    var showComputer = false
    var openProjects: (() -> Void)?
    @State private var pinnedOpen = true
    @State private var projectsOpen = true
    @State private var recentOpen = true

    var body: some View {
        let pinned = store.results.filter { store.pinnedIDs.contains($0.id) }
        let results = store.results.filter { !store.pinnedIDs.contains($0.id) }
        if let failure = store.pinFailure {
            HStack {
                Text(LocalizedStringKey(failure)).font(.footnote).foregroundStyle(.secondary)
                Spacer()
                Button("重试") {
                    if store.searched { store.searchMessages() } else { Task { await store.reload() } }
                }
                .buttonStyle(.borderless).font(.footnote).frame(minHeight: 44)
                .disabled(store.loading || store.searchingMessages)
            }
        }
        if let openProjects {
            if !pinned.isEmpty {
                disclosure("置顶会话", expanded: $pinnedOpen)
                if pinnedOpen { rows(pinned) }
            }
            HStack {
                disclosure("项目", expanded: $projectsOpen)
                if projectsOpen {
                    Button(action: openProjects) {
                        Text("全部").font(.subheadline).foregroundStyle(TalosPalette.muted)
                            .frame(minWidth: 44, minHeight: 44, alignment: .trailing)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).accessibilityLabel("全部项目")
                }
            }
            if projectsOpen {
                ProjectShortcuts(store: store.projectStore) { project in
                    ProjectSessions(scope: store.scope, project: project)
                }
            }
            disclosure("最近会话", expanded: $recentOpen)
            if recentOpen { rows(results) }
            if recentOpen || store.failure != nil { listFooter }
        } else {
            detailedRows(pinned, results)
            listFooter
        }
    }

    private func disclosure(_ title: LocalizedStringKey, expanded: Binding<Bool>) -> some View {
        Button {
            expanded.wrappedValue.toggle()
        } label: {
            HStack(spacing: 8) {
                Text(title).font(.headline)
                Image(systemName: expanded.wrappedValue ? "chevron.down" : "chevron.forward")
                    .font(.caption2.weight(.medium)).foregroundStyle(TalosPalette.muted)
                    .accessibilityHidden(true)
            }
            .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(.isHeader)
        .accessibilityValue(expanded.wrappedValue ? Text("已展开") : Text("已折叠"))
    }

    @ViewBuilder private func detailedRows(_ pinned: [SessionSummary], _ results: [SessionSummary]) -> some View {
        if !pinned.isEmpty {
            heading("置顶会话")
            rows(pinned)
            if !results.isEmpty && store.project == nil && !showComputer && store.filter == .recent {
                heading(LocalizedStringKey(store.filter.rawValue))
            }
        }
        if store.project != nil {
            ForEach(SessionDay.allCases, id: \.self) { day in
                let group = results.filter { SessionDay($0.lastActivity) == day }
                if !group.isEmpty {
                    Text(LocalizedStringKey(day.rawValue)).font(.subheadline.weight(.medium))
                        .foregroundStyle(TalosPalette.muted).padding(.top, 14).accessibilityAddTraits(.isHeader)
                    rows(group)
                }
            }
        } else {
            rows(results)
        }
    }

    private func heading(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .font(.subheadline.weight(.medium))
            .foregroundStyle(TalosPalette.muted)
            .padding(.top, 18).padding(.bottom, 10)
            .accessibilityAddTraits(.isHeader)
    }

    private func rows(_ results: [SessionSummary]) -> some View {
        ForEach(results, id: \.id) { (session: SessionSummary) in
            let project = store.owner(of: session)
            let open: () -> Void = { selection = SessionRoute(source: store, session: session, project: project) }
            Group {
                if openProjects != nil {
                    compactRow(session, project: project)
                } else {
                    detailedRow(session, project: project)
                }
            }
            .contentShape(Rectangle())
            // Native list links also activate on a horizontal drag released inside the cell.
            .onTapGesture(perform: open)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { open() }
            .accessibilityIdentifier("sessions.row")
        }
    }

    private func compactRow(_ session: SessionSummary, project: SessionProject?) -> some View {
        HStack(spacing: 10) {
            Text(verbatim: session.title.isEmpty ? project?.name ?? talosLocalized("普通会话", locale: locale) : session.title)
                .font(.body).lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            if store.waitingIDs.contains(session.id) {
                Text("待确认").font(.caption).foregroundStyle(TalosPalette.gold)
            } else if session.hasActiveTurn {
                SessionActivityRing().frame(width: 15, height: 15)
                    .foregroundStyle(TalosPalette.muted).accessibilityLabel("运行中")
            } else if session.projectID != nil {
                Image(systemName: "folder").font(.footnote).foregroundStyle(TalosPalette.muted)
                    .accessibilityLabel(Text(verbatim: project?.name ?? talosLocalized("项目会话", locale: locale)))
            }
        }
        .frame(minHeight: 48)
        .accessibilityHint(Text(session.lastActivity.formatted(date: .long, time: .shortened)))
    }

    private func detailedRow(_ session: SessionSummary, project: SessionProject?) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: session.title.isEmpty ? project?.name ?? talosLocalized("普通会话", locale: locale) : session.title)
                    .font(.body.weight(.medium)).tracking(-0.2)
                    .foregroundStyle(TalosPalette.ink)
                    .lineLimit(1)
                if store.project == nil || session.hasActiveTurn || store.waitingIDs.contains(session.id) {
                    metadata(session, project: project)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(verbatim: activityTime(session.lastActivity))
                .font(.footnote.monospacedDigit()).foregroundStyle(TalosPalette.muted)
                .lineLimit(1).layoutPriority(1)
                .accessibilityLabel(Text(session.lastActivity.formatted(date: .long, time: .shortened)))
            Image(systemName: "chevron.forward")
                .font(.footnote.weight(.semibold)).foregroundStyle(.tertiary)
                .accessibilityHidden(true)
        }
        .frame(minHeight: store.project == nil ? 74 : 70)
    }

    private func activityTime(_ date: Date) -> String {
        let calendar = Calendar.current
        if calendar.isDateInToday(date) {
            return date.formatted(.verbatim(
                "\(hour: .twoDigits(clock: .twentyFourHour, hourCycle: .zeroBased)):\(minute: .twoDigits)",
                timeZone: .current, calendar: calendar
            ))
        }
        if calendar.isDateInYesterday(date) { return talosLocalized("昨天", locale: locale) }
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: date),
                                           to: calendar.startOfDay(for: .now)).day ?? 0
        if (2...6).contains(days) { return date.formatted(.dateTime.weekday(.abbreviated).locale(locale)) }
        return date.formatted(.dateTime.month(.defaultDigits).day().locale(locale))
    }

    private func metadata(_ session: SessionSummary, project: SessionProject?) -> some View {
        HStack(spacing: 6) {
            if store.waitingIDs.contains(session.id) {
                Circle().fill(TalosPalette.gold).frame(width: 7, height: 7)
                Text("待确认").foregroundStyle(TalosPalette.gold)
                if store.project == nil { Text("·") }
            } else if session.hasActiveTurn {
                SessionActivityRing().frame(width: 11, height: 11)
                    .foregroundStyle(TalosPalette.blue).accessibilityHidden(true)
                Text("运行中").foregroundStyle(TalosPalette.blue)
                if store.project == nil { Text("·") }
            } else if store.project == nil {
                Image(systemName: project == nil ? "message" : "folder").accessibilityHidden(true)
            }
            if showComputer {
                Text(verbatim: store.scope.computerName)
                Text("·")
            }
            if store.project == nil {
                Text(verbatim: project?.name ?? talosLocalized("普通会话", locale: locale))
            }
        }
        .font(.footnote).lineLimit(1).foregroundStyle(TalosPalette.muted)
        .frame(minHeight: 20)
    }

    @ViewBuilder private var listFooter: some View {
        if store.searchingMessages {
            HStack {
                ProgressView("正在搜索消息…")
                Spacer()
                Button("取消") { store.cancelSearch() }.frame(minHeight: 44)
            }
        } else if let failure = store.searchFailure {
            Text(LocalizedStringKey(failure)).foregroundStyle(.secondary)
            Button("重试") { store.searchMessages() }.frame(minHeight: 44)
        } else if store.loading {
            ProgressView().frame(maxWidth: .infinity).padding()
        } else if let failure = store.failure {
            VStack(spacing: 8) {
                Text(LocalizedStringKey(failure)).foregroundStyle(.secondary)
                Button("重试") { Task { await store.reload() } }.frame(minHeight: 44)
            }.frame(maxWidth: .infinity).padding(.vertical, 32)
        } else {
            if store.results.isEmpty {
                Text(store.search.isEmpty ? "暂无会话" : "没有匹配的会话")
                    .font(.subheadline).foregroundStyle(TalosPalette.muted)
                    .padding(.vertical, 14)
            }
            if !store.search.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !store.searched {
                Button("搜索全部消息") { store.searchMessages() }
                    .frame(maxWidth: .infinity, minHeight: 48)
            }
            if store.nextCursor != nil {
                Button("加载更多") { Task { await store.reload(more: true) } }
                    .frame(maxWidth: .infinity, minHeight: 48)
            }
        }
    }
}

private struct SessionActivityRing: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var spinning = false

    var body: some View {
        Circle().trim(from: 0, to: 0.75)
            .stroke(style: StrokeStyle(lineWidth: 2, lineCap: .round))
            .rotationEffect(.degrees(spinning ? 405 : 45))
            .animation(reduceMotion ? nil : .linear(duration: 1.6).repeatForever(autoreverses: false), value: spinning)
            .onAppear { spinning = !reduceMotion }
            .onChange(of: reduceMotion) { _, reduced in spinning = !reduced }
    }
}
#endif

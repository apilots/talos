import TalosModels
import Foundation
import Observation
import ProjectsFeature
import SessionStorage

@Observable @MainActor
final class SessionListStore {
    enum Filter: String, CaseIterable {
        case recent = "最近会话", ordinary = "普通会话", projects = "项目会话", waiting = "待确认", active = "进行中"
    }

    let scope: SessionScope
    private let initialProject: SessionProject?
    var project: SessionProject? {
        guard let initialProject else { return nil }
        return projectStore.refreshed(initialProject)
    }
    let projectStore: ProjectStore
    var projects: [SessionProject] { projectStore.projects }
    private(set) var pinnedIDs = Set<String>()
    private(set) var pinFailure: String?
    private(set) var managingID: String?
    var managementFailure: String?
    private(set) var waitingIDs = Set<String>()
    private(set) var sessions: [SessionSummary] = []
    private(set) var nextCursor: String?
    private(set) var loading = false
    private(set) var failure: String?
    var search = "" {
        didSet {
            if search != oldValue {
                cancelSearch()
                messageIDs.removeAll()
                searchFailure = nil
                searched = false
            }
        }
    }
    private(set) var searchingMessages = false
    private(set) var searched = false
    private(set) var searchFailure: String?
    private var messageIDs = Set<String>()
    private var seenCursors = Set<String>()
    @ObservationIgnored private var searchTask: Task<Void, Never>?
    var filter = Filter.recent
    var activeOnly: Bool {
        get { filter == .active }
        set { filter = newValue ? .active : .recent }
    }
    private var generation = 0

    init(scope: SessionScope, project: SessionProject? = nil) {
        self.scope = scope
        self.initialProject = project
        projectStore = ProjectStore(service: scope.service, computerName: scope.computerName,
                                    openedProjectID: project?.id, isCurrent: { scope.drafts.isCurrent }, explain: scope.explain)
    }

    func owner(of session: SessionSummary) -> SessionProject? {
        guard let id = session.projectID else { return nil }
        if let project, project.id == id { return project }
        return projects.first { $0.id == id } ?? SessionProject(id: id, name: "项目会话", available: false)
    }

    func loadProjects() async {
        if project == nil { await projectStore.load() }
    }

    private func matchesContext(_ row: SessionSummary, _ query: String) -> Bool {
        query.isEmpty || row.title.localizedStandardContains(query)
            || scope.computerName.localizedStandardContains(query)
            || owner(of: row)?.name.localizedStandardContains(query) == true
            || owner(of: row)?.directory.localizedStandardContains(query) == true
    }

    var results: [SessionSummary] {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        return sessions.filter {
            guard messageIDs.contains($0.id) || matchesContext($0, query) else { return false }
            switch filter {
            case .recent: return true
            case .ordinary: return $0.projectID == nil
            case .projects: return $0.projectID != nil
            case .waiting: return waitingIDs.contains($0.id)
            case .active: return $0.hasActiveTurn && !waitingIDs.contains($0.id)
            }
        }
    }

    func change(_ selected: SessionSummary, _ change: SessionChange) async {
        // The title and activity can change while the context menu is visible.
        guard let manager = scope.management, scope.drafts.isCurrent, managingID == nil,
              !searchingMessages, let row = sessions.first(where: { $0.id == selected.id }),
              row.projectID == selected.projectID, owner(of: row)?.available != false else { return }
        managingID = row.id
        managementFailure = nil
        defer { managingID = nil }
        do {
            switch change {
            case .pin(let pinned):
                guard pinned != pinnedIDs.contains(row.id) else { return }
                try await manager.setPinned(pinned, sessionID: row.id)
                guard scope.drafts.isCurrent else { return }
                // Only a matching server acknowledgement changes the displayed pin.
                if pinned { pinnedIDs.insert(row.id) } else { pinnedIDs.remove(row.id) }
            case .rename(let title):
                guard row.title == selected.title else { throw ServiceError.invalidRequest }
                _ = try await manager.renameSession(title, sessionID: row.id, projectID: row.projectID)
            case .delete:
                try await manager.deleteSession(sessionID: row.id)
                guard scope.drafts.isCurrent else { return }
                sessions.removeAll { $0.id == row.id }
                pinnedIDs.remove(row.id)
                waitingIDs.remove(row.id)
                messageIDs.remove(row.id)
                do {
                    try scope.drafts.scoped(projectID: row.projectID).save(SessionDraft(), for: row.id)
                } catch {
                    managementFailure = "会话已删除，未能清除本机草稿。"
                }
                await projectStore.load()
            }
        } catch {
            guard scope.drafts.isCurrent, !Task.isCancelled else { return }
            managementFailure = scope.explain(error, fallback: "未能确认会话变更，请刷新后核对。")
        }
        // Refresh after a lost response too. Never replay a write or invert a stale pin.
        guard scope.drafts.isCurrent, !Task.isCancelled else { return }
        await refreshResults()
    }

    func refreshResults() async {
        if searched { searchMessages() } else { await reload() }
    }

    func cancelSearch() {
        searchTask?.cancel()
        searchTask = nil
        searchingMessages = false
    }

    func searchMessages() {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty, scope.drafts.isCurrent else { return }
        cancelSearch()
        searchFailure = nil
        searched = false
        searchingMessages = true
        searchTask = Task { [weak self] in await self?.scan(query) }
    }

    private func scan(_ query: String) async {
        defer { if !Task.isCancelled { searchingMessages = false; searchTask = nil } }
        let service = scope.service
        var offset = 0
        var matches = Set<String>()
        do {
            try await loadPage(more: false)
            var request = generation
            repeat {
                guard scope.drafts.isCurrent, !Task.isCancelled, request == generation else { return }
                let candidates = sessions.dropFirst(offset).filter { !matchesContext($0, query) }
                offset = sessions.count
                for start in stride(from: 0, to: candidates.count, by: 3) {
                    guard scope.drafts.isCurrent, !Task.isCancelled, request == generation else { return }
                    let batch = candidates[start..<min(start + 3, candidates.count)]
                    let found = try await withThrowingTaskGroup(of: String?.self) { group in
                        for row in batch {
                            group.addTask {
                                try await SessionMessageSearch.contains(query, sessionID: row.id, service: service)
                                    ? row.id : nil
                            }
                        }
                        var ids: [String] = []
                        for try await id in group { if let id { ids.append(id) } }
                        return ids
                    }
                    guard scope.drafts.isCurrent, !Task.isCancelled, request == generation else { return }
                    matches.formUnion(found)
                    messageIDs = matches
                }
                guard nextCursor != nil else { break }
                try await loadPage(more: true)
                request = generation
            } while true
            messageIDs = matches
            searched = true
        } catch {
            guard !Task.isCancelled, scope.drafts.isCurrent else { return }
            searchFailure = scope.explain(error, fallback: "未能完成消息搜索，请重试。")
        }
    }

    func reload(more: Bool = false) async {
        guard scope.drafts.isCurrent, !more || (!loading && nextCursor != nil) else { return }
        if searchingMessages || searched { return }
        do { try await loadPage(more: more) }
        catch {
            guard !Task.isCancelled, scope.drafts.isCurrent else { return }
            failure = scope.explain(error, fallback: "暂时无法获取会话。")
        }
    }

    private func loadPage(more: Bool) async throws {
        try Task.checkCancellation()
        generation += 1
        let request = generation
        let cursor = more ? nextCursor : nil
        loading = true
        failure = nil
        defer { if request == generation { loading = false } }
        do {
            async let pins = more ? nil : scope.management?.pinnedSessions(projectID: project?.id)
            let page: SessionPage
            if let project {
                page = try await scope.service.list(projectID: project.id, cursor: cursor)
                guard page.sessions.allSatisfy({ $0.projectID == project.id }) else { throw ServiceError.forbidden }
            } else {
                page = try await scope.service.recent(cursor: cursor)
            }
            var pinError = more ? pinFailure : nil
            var first: [SessionSummary] = []
            if !more {
                do {
                    first = try await pins ?? []
                    if let project, !first.allSatisfy({ $0.projectID == project.id }) { throw ServiceError.forbidden }
                } catch {
                    guard request == generation, !Task.isCancelled, scope.drafts.isCurrent else { throw CancellationError() }
                    switch error as? ServiceError {
                    case .network, .unavailable:
                        // Prefer the new page's title and pin state to previously loaded rows.
                        let loaded = Set(page.sessions.map(\.id))
                        first = sessions.filter { pinnedIDs.contains($0.id) && !loaded.contains($0.id) }
                        first += page.sessions.filter { $0.pinned == nil && pinnedIDs.contains($0.id) }
                    default:
                        first = []
                    }
                    pinError = scope.explain(error, fallback: "部分置顶会话可能未显示。")
                }
            }
            var rows = more ? sessions : []
            var waiting = more ? waitingIDs : []
            if more, pinError != nil {
                // A later page can replace a cached pin, including its title and activity.
                let loaded = Set(page.sessions.map(\.id))
                rows.removeAll { loaded.contains($0.id) }
                waiting.subtract(loaded)
            }
            var ids = Set(rows.map(\.id))
            let incoming = (first + page.sessions).filter { ids.insert($0.id).inserted }
            for row in incoming where row.hasActiveTurn {
                guard request == generation, !Task.isCancelled, scope.drafts.isCurrent else { throw CancellationError() }
                if try await scope.service.waitingForInput(sessionID: row.id) { waiting.insert(row.id) }
            }
            guard request == generation, !Task.isCancelled, scope.drafts.isCurrent else { return }
            rows.append(contentsOf: incoming)
            if !more { seenCursors.removeAll() }
            if let next = page.nextCursor, !seenCursors.insert(next).inserted { throw ServiceError.invalidResponse }
            if !more { pinnedIDs = Set(first.map(\.id)) }
            // A failed index request must not discard pin flags from the scoped list.
            if pinError != nil {
                for row in page.sessions {
                    if row.pinned == true { pinnedIDs.insert(row.id) }
                    if row.pinned == false { pinnedIDs.remove(row.id) }
                }
            }
            pinFailure = pinError
            waitingIDs = waiting
            sessions = rows
            nextCursor = page.nextCursor
        } catch {
            guard request == generation else { return }
            throw error
        }
    }
}

enum SessionDay: String, CaseIterable {
    case today = "今天", yesterday = "昨天", older = "更早"

    init(_ date: Date, calendar: Calendar = .current) {
        if calendar.isDateInToday(date) { self = .today }
        else if calendar.isDateInYesterday(date) { self = .yesterday }
        else { self = .older }
    }
}

import TalosModels
import Foundation
import Observation

@Observable @MainActor
package final class ProjectStore {
    package let computerName: String
    package private(set) var projects: [SessionProject] = []
    private(set) var loading = false
    package private(set) var failure: String?
    private(set) var saving = false
    private(set) var editFailure: String?
    private(set) var ready = true
    private var loaded = false
    private var generation = 0
    private let openedProjectID: String?
    private let service: any ProjectServing
    private let isCurrent: () -> Bool
    private let explain: (Error, String) -> String

    package init(service: any ProjectServing, computerName: String, openedProjectID: String? = nil,
                 isCurrent: @escaping () -> Bool,
                 explain: @escaping (Error, String) -> String) {
        self.openedProjectID = openedProjectID
        self.service = service
        self.computerName = computerName
        self.isCurrent = isCurrent
        self.explain = explain
    }

    package func setReady(_ value: Bool) {
        guard ready != value else { return }
        ready = value
        generation += 1
        loading = false
        loaded = false
        if saving {
            failure = "连接中断，请刷新项目，确认更改是否生效。"
            editFailure = failure
        }
    }

    package var shortcuts: ArraySlice<SessionProject> { projects.prefix(3) }

    package func refreshed(_ initial: SessionProject) -> SessionProject {
        let latest = projects.first { $0.id == initial.id }
        if ready, loaded, let latest { return latest }
        let prior = latest ?? initial
        return SessionProject(id: prior.id, name: prior.name, directory: prior.directory,
                              sessionCount: prior.sessionCount, available: false)
    }

    func matches(_ search: String) -> [SessionProject] {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        return projects.filter {
            query.isEmpty || $0.name.localizedCaseInsensitiveContains(query)
                || $0.directory.localizedCaseInsensitiveContains(query)
        }
    }

    package func load() async {
        guard ready, isCurrent(), !saving else { return }
        generation += 1
        let request = generation
        loading = true
        defer { if request == generation { loading = false } }
        do {
            var response = try await service.projects()
            guard current(request) else { return }
            // Project listings can retain a default available status after a folder disappears.
            // Recheck the opened directory only, so refreshing Home never scans every folder.
            if let openedProjectID, let index = response.firstIndex(where: { $0.id == openedProjectID }),
               response[index].available {
                let row = response[index]
                let verified: String?
                do {
                    verified = try await service.validateProjectDirectory(row.directory)
                } catch ServiceError.forbidden, ServiceError.server {
                    verified = nil
                }
                guard current(request) else { return }
                if verified != row.directory {
                    response[index] = SessionProject(id: row.id, name: row.name, directory: row.directory,
                                                     sessionCount: row.sessionCount, available: false)
                }
            }
            projects = response.sorted { $0.sessionCount > $1.sessionCount }
            failure = nil
            loaded = true
        } catch {
            guard current(request) else { return }
            loaded = false
            failure = explain(error, "暂时无法获取项目。")
        }
    }

    var browser: (any DirectoryBrowsing)? { service as? any DirectoryBrowsing }

    package var canEdit: Bool { ready && loaded && !loading && !saving && isCurrent() }

    package func beginEditing() { editFailure = nil }

    func save(project: SessionProject?, name: String, directory: String) async -> Bool {
        let path = directory.trimmingCharacters(in: .whitespacesAndNewlines)
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard canEdit, !Task.isCancelled else { return false }
        if let project {
            guard project.available, !title.isEmpty, title != project.name else { return false }
            guard projects.contains(project) else {
                editFailure = "项目已更新，请重新打开后修改。"
                return false
            }
        } else if path.isEmpty {
            return false
        }
        saving = true
        editFailure = nil
        defer { saving = false }
        let request = generation
        var writing = false
        do {
            let result: SessionProject
            if let project {
                writing = true
                result = try await service.renameProject(projectID: project.id, name: title)
                guard result.id == project.id else { throw ServiceError.invalidResponse }
            } else {
                let verified = try await service.validateProjectDirectory(path)
                guard current(request) else { return false }
                guard !projects.contains(where: { $0.directory == verified }) else {
                    editFailure = "这个目录已添加，请在全部项目中打开。"
                    return false
                }
                let leaf = verified.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init)
                let projectName = title.isEmpty ? (leaf ?? "project") : title
                writing = true
                result = try await service.createProject(name: projectName, directory: verified)
            }
            guard current(request) else { return false }
            projects.removeAll { $0.id == result.id }
            projects.insert(result, at: 0)
            projects.sort { $0.sessionCount > $1.sessionCount }
            return true
        } catch {
            guard current(request) else { return false }
            if writing {
                editFailure = explain(error, "未能确认更改。请关闭后刷新项目。")
                switch error as? ServiceError {
                case .network, .invalidResponse, .unavailable:
                    loaded = false
                    editFailure = "未能确认更改。请关闭后刷新项目。"
                    failure = editFailure
                default: break
                }
            } else {
                editFailure = explain(error, "请确认电脑上的目录存在，并且允许读取。")
            }
            return false
        }
    }

    private func current(_ request: Int) -> Bool {
        request == generation && !Task.isCancelled && isCurrent()
    }
}

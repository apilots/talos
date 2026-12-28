import Foundation
import SessionStorage
import TalosModels

/// A snapshot of the authenticated directory. Creation always resolves to a single online owner.
@MainActor
public struct HomeComputers {
    let current: Computer
    let entries: [Computer]
    let refreshing: Bool
    let failed: Bool
    let refresh: () -> Void
    let select: (Computer) -> Void
    let settings: () -> Void
    let connection: () -> Void
    let management: (Computer) -> (any SessionManaging)?
    let build: (Computer) -> (any SessionServing, SessionDraftStore)

    public init(current: Computer, entries: [Computer], refreshing: Bool, failed: Bool,
                refresh: @escaping () -> Void, select: @escaping (Computer) -> Void,
                settings: @escaping () -> Void, connection: @escaping () -> Void,
                management: @escaping (Computer) -> (any SessionManaging)? = { _ in nil },
                build: @escaping (Computer) -> (any SessionServing, SessionDraftStore)) {
        self.current = current
        self.entries = entries
        self.refreshing = refreshing
        self.failed = failed
        self.refresh = refresh
        self.select = select
        self.settings = settings
        self.connection = connection
        self.management = management
        self.build = build
    }
}

struct ComputerChoices {
    let entries: [Computer]

    func label(for computer: Computer) -> String {
        if entries.contains(where: { $0.id != computer.id && $0.name == computer.name }) {
            return computer.name + " · " + computer.id
        }
        return computer.name
    }

    func matches(_ query: String, available: Bool) -> [Computer] {
        let search = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return entries.filter {
            $0.available == available && (search.isEmpty || $0.name.localizedStandardContains(search)
                                          || $0.id.localizedStandardContains(search))
        }
    }

    func destination(id: String?, refreshing: Bool, failed: Bool) -> Computer? {
        guard let id, !refreshing, !failed else { return nil }
        return entries.first { $0.id == id && $0.available }
    }
}

enum WorkspaceAction: String, Identifiable, Hashable {
    case projects, files, plugins, memory, automation, computers, settings, connection, compose
    var id: String { rawValue }
    static let tools: [Self] = [.projects, .files, .plugins, .memory, .automation, .computers]
}

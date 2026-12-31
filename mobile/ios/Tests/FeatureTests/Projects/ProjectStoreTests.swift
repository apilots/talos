import TalosModels
@testable import ProjectsFeature
import Testing

private actor ProjectFixture: ProjectServing {
    private(set) var writes: [SessionProject] = []
    private var blocked: CheckedContinuation<Void, Never>?
    private let started: AsyncStream<Void>.Continuation
    let validations: AsyncStream<Void>

    init() {
        (validations, started) = AsyncStream.makeStream()
    }

    var directory: [SessionProject]?
    func replace(with rows: [SessionProject]) { directory = rows }

    func projects() async throws -> [SessionProject] {
        directory ?? [SessionProject(id: "p", name: "Notes", directory: "/Notes", sessionCount: 3),
         SessionProject(id: "q", name: "Missing", directory: "/Missing", available: false)]
    }

    private var validationError: ServiceError?
    func setValidationError(_ error: ServiceError?) { validationError = error }

    func validateProjectDirectory(_ path: String) async throws -> String {
        if path == "/Notes" {
            if let validationError { throw validationError }
            return path
        }
        if path == "/restricted" { throw ServiceError.forbidden }
        if path == "/wait" {
            started.yield()
            await withCheckedContinuation { blocked = $0 }
        }
        return "/Owner/项目"
    }

    func resume() { blocked?.resume() }

    func createProject(name: String, directory: String) async throws -> SessionProject {
        let project = SessionProject(id: "new", name: name, directory: directory)
        writes.append(project)
        return project
    }

    func renameProject(projectID: String, name: String) async throws -> SessionProject {
        if name == "timeout" { throw ServiceError.network }
        let project = SessionProject(id: projectID, name: name, directory: "/Notes", sessionCount: 3)
        writes.append(project)
        return project
    }

    func list(projectID: String, cursor: String?) async throws -> SessionPage { throw ServiceError.invalidRequest }
}

@MainActor
struct ProjectStoreTests {
    private let fixture = ProjectFixture()

    private func store(isCurrent: @escaping () -> Bool = { true }) -> ProjectStore {
        ProjectStore(service: fixture, computerName: "Mac", isCurrent: isCurrent, explain: { _, message in message })
    }

    @Test func openedDirectoryRechecksAvailabilityWhenListStatusIsStale() async throws {
        let store = ProjectStore(service: fixture, computerName: "Mac", openedProjectID: "p",
                                 isCurrent: { true }, explain: { _, message in message })
        await store.load()
        let original = try #require(store.projects.first)
        #expect(original.available)
        await fixture.setValidationError(.server(code: "pathNotFound"))
        await store.load()
        let hidden = store.refreshed(original)
        #expect(!hidden.available)
        #expect(!(await store.save(project: hidden, name: "Blocked", directory: "")))
        #expect(await fixture.writes.isEmpty)
        await fixture.setValidationError(nil)
        await store.load()
        #expect(store.refreshed(hidden) == original)
        await fixture.setValidationError(.unauthorized)
        await store.load()
        #expect(store.failure != nil && !store.canEdit)
        #expect(!store.refreshed(original).available)
    }

    @Test func shortcutsAndProjectAccessTrackTheCurrentDirectory() async throws {
        let store = store()
        let rows = (1...4).map { SessionProject(id: String($0), name: "Project", sessionCount: $0) }
        await fixture.replace(with: rows)
        await store.load()
        #expect(store.shortcuts.map(\.id) == ["4", "3", "2"])
        #expect(store.matches("").count == 4)
        let original = rows[0]
        await fixture.replace(with: Array(rows.dropFirst()))
        await store.load()
        let missing = store.refreshed(original)
        #expect(!missing.available)
        #expect(!(await store.save(project: missing, name: "Changed", directory: "")))
        #expect(await fixture.writes.isEmpty)
        await fixture.replace(with: rows)
        await store.load()
        #expect(store.refreshed(missing) == original)
        store.setReady(false)
        #expect(!store.refreshed(original).available)
    }

    @Test func addCanonicalDirectorySearchAndRenameByID() async throws {
        let store = store()
        await store.load()
        #expect(await store.save(project: nil, name: " ", directory: "/owner/项目"))
        let project = try #require(store.matches(" owner ").first)
        #expect(project.directory == "/Owner/项目")
        #expect(project.name == "项目")
        #expect(!(await store.save(project: nil, name: "Duplicate", directory: "/owner/项目")))
        #expect(await fixture.writes.count == 1)
        let prior = try #require(store.matches("NOTES").first)
        #expect(await store.save(project: prior, name: " 文档 ", directory: "/ignored"))
        #expect(store.matches("文档").first?.id == prior.id)
        #expect(!(await store.save(project: prior, name: "stale", directory: "")))
    }

    @Test func restrictedAndUnavailableStayReadOnlyAndUnknownOutcomeRequiresRefresh() async throws {
        let store = store()
        await store.load()
        let unavailable = try #require(store.matches("missing").first)
        #expect(!(await store.save(project: unavailable, name: "test", directory: "")))
        #expect(!(await store.save(project: nil, name: "test", directory: "/restricted")))
        #expect(store.editFailure != nil)
        #expect(await fixture.writes.isEmpty)
        let prior = try #require(store.matches("notes").first)
        #expect(!(await store.save(project: prior, name: "timeout", directory: "")))
        #expect(!store.canEdit)
        #expect(store.projects.first == prior)
        await store.load()
        #expect(store.canEdit)
    }

    @Test(arguments: [true, false])
    func logoutOrReconnectDuringValidationCannotWrite(logout: Bool) async {
        var current = true
        let store = store { current }
        await store.load()
        let save = Task { await store.save(project: nil, name: "", directory: "/wait") }
        for await _ in fixture.validations { break }
        #expect(!store.canEdit)
        if logout {
            current = false
        } else {
            store.setReady(false)
            store.setReady(true)
        }
        await fixture.resume()
        #expect(!(await save.value))
        #expect(await fixture.writes.isEmpty)
        #expect(!store.canEdit)
    }
}

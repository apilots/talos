import TalosModels
import Foundation
import Testing
@testable import SessionsFeature
import SessionStorage

private actor SessionFixture: SessionServing, SessionCatalogServing, AttachmentServing, SessionPreferencesServing {
    typealias UploadProgress = @Sendable (Int64, Int64) -> Void
    var uploadCount = 0
    private var firstUpload: (@Sendable (UploadProgress?) async throws -> Void)?

    func interceptFirstUpload(_ action: @escaping @Sendable (UploadProgress?) async throws -> Void) {
        firstUpload = action
    }

    var defaultMode: SessionPermissionMode = .askForApproval
    let admissions: [Result<TurnAdmission, ServiceError>]
    var requests = [TurnSubmission]()
    var stops = [String]()
    var initial: SessionSnapshot
    nonisolated let updates: [SessionSnapshot]
    var pages = [SessionPage]()
    var listError: ServiceError?

    init(admissions: [Result<TurnAdmission, ServiceError>] = [],
         initial: SessionSnapshot = .init(messages: []), updates: [SessionSnapshot] = [],
         pages: [SessionPage] = [], listError: ServiceError? = nil) {
        self.admissions = admissions
        self.initial = initial
        self.updates = updates
        self.pages = pages
        self.listError = listError
    }

    func list(cursor: String?) async throws -> SessionPage {
        if let listError { throw listError }
        return pages.removeFirst()
    }

    private var delayedBaseline = false
    func delayFirstSnapshot() { delayedBaseline = true }

    func snapshot(sessionID: String) async throws -> SessionSnapshot {
        if delayedBaseline {
            delayedBaseline = false
            return .init(messages: [])
        }
        return initial
    }

    nonisolated func updates(sessionID: String, after: String?) -> AsyncThrowingStream<SessionSnapshot, Error> {
        AsyncThrowingStream { continuation in
            updates.forEach { continuation.yield($0) }
            continuation.finish()
        }
    }

    func start(_ submission: TurnSubmission) async throws -> TurnAdmission {
        requests.append(submission)
        return try admissions[requests.count - 1].get()
    }

    func interrupt(sessionID: String, turnID: String) async throws { stops.append(turnID) }

    func providers() async throws -> [AgentProvider] {
        [.init(id: "kernel", name: "Talos"), .init(id: "codex", name: "Codex")]
    }

    private var modes: [SessionPermissionMode] = [.askForApproval, .fullAccess]
    func clearModes() { modes = [] }

    func setDefaultMode(_ mode: SessionPermissionMode) { defaultMode = mode }

    private var refreshCatalog: (@Sendable () async throws -> SessionCatalog)?
    func onRefresh(_ action: @escaping @Sendable () async throws -> SessionCatalog) { refreshCatalog = action }

    func sessionCatalog(provider: String, refresh: Bool = false) async throws -> SessionCatalog {
        if refresh, let refreshCatalog {
            self.refreshCatalog = nil
            return try await refreshCatalog()
        }
        let choices = try await models(provider: provider).map {
            SessionModelChoice(model: $0, toggle: false, reset: .off)
        }
        return SessionCatalog(choices: choices, permissionModes: provider == "kernel" ? modes : [],
                              defaultMode: provider == "kernel" ? defaultMode : nil,
                              defaultAttachmentKinds: provider == "kernel" ? ["image", "file"] : ["image"])
    }

    func uploadAttachment(filename: String, data: Data, projectID: String?,
                          progress: (@Sendable (Int64, Int64) -> Void)?) async throws -> SessionAttachment {
        uploadCount += 1
        let uploadID = uploadCount == 1 ? "first" : "uploaded"
        if uploadCount == 1 {
            guard let firstUpload else { throw ServiceError.network }
            try await firstUpload(progress)
        }
        progress?(1, 1)
        return SessionAttachment(id: uploadID, userID: "actor", computerID: "mac", projectID: projectID,
                                 filename: filename, mimeType: "text/plain", sizeBytes: UInt64(data.count))
    }

    let personal = SessionAttachment(id: "personal", userID: "actor", computerID: "mac", projectID: nil,
                                     filename: "Demo.txt", mimeType: "text/plain", sizeBytes: 3)
    let scoped = SessionAttachment(id: "project", userID: "actor", computerID: "mac", projectID: "p",
                                   filename: "Review.md", mimeType: "text/markdown", sizeBytes: 5)

    func session(id: String) async throws -> SessionSummary {
        SessionSummary(id: id, title: "Title", lastActivity: .now, hasActiveTurn: false, providerKind: "kernel")
    }

    func attachments(projectID: String?, cursor: String?) async throws -> AttachmentPage {
        if cursor == nil { return AttachmentPage(files: [personal], nextCursor: "page2") }
        return AttachmentPage(files: [personal, scoped])
    }

    func attachment(fileID: String, projectID: String?) async throws -> SessionAttachment {
        guard let file = [personal, scoped].first(where: { $0.id == fileID && $0.matches(projectID: projectID) })
        else { throw ServiceError.forbidden }
        return file
    }

    var preferenceReads = 0
    private var release: CheckedContinuation<Void, Never>?
    func resumeFirstRead() { release?.resume(); release = nil }

    func sessionPreferences(sessionID: String, provider: String, refresh: Bool = false) async throws -> SessionPreferences {
        preferenceReads += 1
        if preferenceReads == 1 {
            await withCheckedContinuation { release = $0 }
        }
        return SessionPreferences(userID: "actor", nodeID: "mac", sessionID: sessionID, title: "Test",
                                  provider: provider, models: [], selected: try await models(provider: provider)[0],
                                  effort: nil, permissionModes: modes, defaultMode: defaultMode, overrideMode: nil)
    }

    func updateSessionPreferences(_ change: SessionPreferenceChange, expected: SessionPreferences,
                                  confirmedAccess: Bool) async throws -> SessionPreferences {
        throw ServiceError.invalidRequest
    }

    func models(provider: String) async throws -> [SessionModel] {
        [.init(provider: "demo", modelID: "model", name: "Demo", efforts: ["low", "high"], defaultEffort: "low")]
    }
}

@MainActor
struct SessionFlowTests {
    private let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    private let row = SessionSummary(id: "session", title: "Release", lastActivity: .now,
                                     hasActiveTurn: false, providerKind: "codex")

    private func scope(_ service: SessionFixture, user: String = "actor", computer: String = "mac",
                       unavailable: @escaping () -> Void = {}) -> SessionScope {
        SessionScope(service: service,
                     drafts: SessionDraftStore(userID: user, computerID: computer, root: root),
                     computerName: computer, onUnauthorized: {}, onUnavailable: unavailable)
    }

    @Test func preferenceReadsShareOnlyAnInFlightRequestForTheSameConversation() async throws {
        let service = SessionFixture()
        let reader = SessionPreferenceReader()
        let first = Task { try await reader.read(service, sessionID: "one", provider: "codex") }
        while await service.preferenceReads == 0 { await Task.yield() }
        let release = Task { await service.resumeFirstRead() }
        let sheet = try await reader.read(service, sessionID: "one", provider: "codex")
        await release.value
        #expect(try await first.value == sheet)
        #expect(await service.preferenceReads == 1)
        await service.setDefaultMode(.fullAccess)
        let updated = try await reader.read(service, sessionID: "one", provider: "codex")
        #expect(updated.effectiveMode == .fullAccess)
        #expect(await service.preferenceReads == 2)
    }

    @Test func agentSheetCannotUseAnOrdinarySessionRead() async throws {
        let service = SessionFixture()
        let reader = SessionPreferenceReader()
        let first = Task { try await reader.read(service, sessionID: "one", provider: "codex") }
        while await service.preferenceReads == 0 { await Task.yield() }
        let release = Task { await service.resumeFirstRead() }
        await #expect(throws: ServiceError.unavailable) {
            try await reader.read(service, sessionID: "one", provider: "codex", agentID: "lead")
        }
        await release.value
        #expect(try await first.value.sessionID == "one")
    }

    @Test func commandResponseFollowsOnlyTheCurrentManualCompaction() {
        func item(_ id: String, trigger: String = "user_requested", status: String = "running",
                  outcome: String? = nil) -> SessionCompaction {
            .init(turnID: id, messageID: "m", blockID: "b", stage: status == "running" ? "summarizing" : "completed",
                  trigger: trigger, status: status, outcome: outcome)
        }
        let active = SessionSnapshot(messages: [], activeTurnID: "current", compaction: item("current", trigger: "automatic"))
        #expect(active.runningCompaction == .compacting("summarizing"))
        #expect(SessionSnapshot(messages: [], activeTurnID: "next", compaction: item("old")).runningCompaction == nil)
        var tracker = ManualCompaction(previousTurnID: "old")
        #expect(tracker.observe(item("old", status: "completed", outcome: "applied")) == nil)
        #expect(tracker.observe(item("auto", trigger: "automatic")) == nil)
        #expect(tracker.observe(item("current")) == .compacting("summarizing"))
        #expect(tracker.observe(item("other", status: "completed")) == nil)
        #expect(tracker.observe(item("current", status: "cancelled")) == .compacted("cancelled"))
        #expect(tracker.observe(item("current", status: "failed")) == .compacted("failed"))
        #expect(tracker.observe(item("current", status: "completed", outcome: "no_changes")) == .compacted("no_changes"))
        for outcome in ["applied", "no_changes", "trimmed_fallback_applied"] {
            #expect(ComposerResponse.compacted(outcome).dismissalDelay == .seconds(4))
        }
        for outcome in ["cancelled", "rejected_missing_summary", "failed_provider_error"] {
            #expect(ComposerResponse.compacted(outcome).dismissalDelay == nil)
        }
        #expect(ComposerResponse.cleared.dismissalDelay == .milliseconds(3500))
        #expect(ComposerResponse.modelChanged.dismissalDelay == .milliseconds(3500))
        #expect(ComposerResponse.failure(.model, "error").dismissalDelay == nil)
        #expect(ComposerResponse.status.dismissalDelay == nil)
    }

    @Test func contextCommandsPreserveDraftAndRecoverOutcomeWhenStreamIsUnavailable() async {
        struct Manager: SessionContextManaging {
            var fail = false
            func changeContext(_ action: SessionContextAction, sessionID: String, projectID: String?) async throws {
                if fail { throw ServiceError.network }
            }
        }
        defer { try? FileManager.default.removeItem(at: root) }
        let outcome = SessionCompaction(turnID: "turn", messageID: "m", blockID: "b", stage: "completed",
                                        trigger: "user_requested", status: "completed", outcome: "no_changes")
        let latest = SessionSnapshot(messages: [], compaction: outcome)
        let service = SessionFixture(initial: latest)
        await service.delayFirstSnapshot()
        let chat = ConversationStore(scope: scope(service), session: row)
        chat.setText("unfinished")
        await chat.changeContext(.compact, sessionID: row.id, manager: Manager())
        #expect(chat.composerResponse == .compacted("no_changes"))
        let stale = ConversationStore(scope: scope(SessionFixture(initial: latest, updates: [latest])), session: row)
        await stale.changeContext(.compact, sessionID: row.id, manager: Manager())
        #expect(stale.composerResponse == .compactionFinished)
        await service.delayFirstSnapshot()
        await chat.changeContext(.compact, sessionID: row.id, manager: Manager(fail: true))
        #expect(chat.composerResponse == .failure(.compact, "网络连接中断，请稍后重试。"))
        await chat.changeContext(.clear, sessionID: row.id, manager: Manager())
        #expect(chat.composerResponse == .cleared)
        #expect(chat.draft.text == "unfinished")
    }

    @Test func providerLoginAndAccountExpiryHaveSeparateRecovery() {
        defer { try? FileManager.default.removeItem(at: root) }
        var expired = false
        let scope = SessionScope(service: SessionFixture(),
                                 drafts: SessionDraftStore(userID: "actor", computerID: "mac", root: root),
                                 computerName: "Mac", onUnauthorized: { expired = true }, onUnavailable: {})
        let error = ServiceError.server(code: "providerAuthenticationRequired")
        #expect(scope.explain(error, fallback: "") == "请先在电脑上登录此 Agent Provider，然后重新加载。")
        #expect(!expired)
        _ = scope.explain(ServiceError.unauthorized, fallback: "")
        #expect(expired)
    }

    @Test func childAppearsInRosterBeforeItsFirstTurn() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let final = SessionSnapshot(messages: [], lastEventID: "end", completedTurnIDs: ["t"])
        let service = SessionFixture(initial: .init(messages: [], activeTurnID: "t"), updates: [final])
        await service.delayFirstSnapshot()
        let child = SessionChild(id: "child", path: "/root/reviewer", status: .running, statusAt: .now)
        let view = ConversationStore(scope: scope(service), session: nil, child: child)
        await view.observe()
        #expect(view.snapshot == final)
    }

    @Test func childUsesSessionTimelineWithoutParentDraftOrControl() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let final = SessionSnapshot(messages: [.init(id: "m", role: .assistant, text: "done", turnID: "t")],
                                    lastEventID: "end", completedTurnIDs: ["t"])
        let service = SessionFixture(initial: .init(messages: [], activeTurnID: "t", lastEventID: "base"),
                                     updates: [.init(messages: [], activeTurnID: "t", lastEventID: "delta"), final])
        let owner = scope(service)
        let child = SessionChild(id: "child", path: "/root/reviewer", status: .running, statusAt: .now)
        let parent = ConversationStore(scope: owner, session: row)
        parent.setText("draft")
        parent.flush()
        let view = ConversationStore(scope: owner, session: nil, child: child)
        await view.observe()
        #expect(view.snapshot == final)
        #expect(view.draft.text.isEmpty)
        #expect(view.sessionID == child.id)
        #expect(!view.canSend)
        await view.send()
        await view.stop()
        #expect(await service.requests.isEmpty)
        #expect(await service.stops.isEmpty)
        #expect(try owner.drafts.load(row.id).text == "draft")
    }

    @Test func browseAllPagesAndStageOnlyInTheSelectedDraft() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let owner = scope(service)
        let project = SessionProject(id: "p", name: "Notes")
        let files = FilesStore(scope: owner, projectID: project.id)
        await files.reload()
        #expect(files.files.count == 2)
        #expect(files.matching("review") == [service.scoped])
        #expect(files.matching("PLAIN") == [service.personal])
        let existing = ConversationStore(scope: owner, session: row)
        existing.setText("keep")
        existing.flush()
        for _ in 0..<2 { try await owner.stage(service.personal, session: row, project: nil) }
        let restored = try owner.drafts.load(row.id)
        #expect(restored.text == "keep")
        #expect(restored.attachments == [service.personal])
        try await owner.stage(service.scoped, session: nil, project: project)
        #expect(try files.scope.drafts.load(nil).attachments == [service.scoped])
        #expect(try owner.drafts.load(nil).attachments.isEmpty)
        await #expect(throws: ServiceError.forbidden) {
            try await owner.stage(service.scoped, session: row, project: nil)
        }
        let other = FilesStore(scope: scope(service, computer: "other"), projectID: project.id)
        await other.reload()
        #expect(other.failure != nil)
        #expect(other.files.isEmpty)
    }

    @Test func scopedAttachmentsSurviveRetryAndRejectForeignReferences() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture(admissions: [.failure(.network), .success(.init(turnID: "turn", status: .accepted))])
        let project = SessionProject(id: "p", name: "Notes")
        let chat = ConversationStore(scope: scope(service), session: nil, project: project)
        await chat.loadCatalog()
        func file(_ user: String, _ node: String, _ project: String?) -> SessionAttachment {
            SessionAttachment(id: "file", userID: user, computerID: node, projectID: project,
                              filename: "notes.txt", mimeType: "text/plain", sizeBytes: 5)
        }
        chat.attach(file("other", "mac", "p"))
        chat.attach(file("actor", "other", "p"))
        chat.attach(file("actor", "mac", "other"))
        #expect(chat.draft.attachments.isEmpty)
        let reference = file("actor", "mac", "p")
        chat.attach(reference)
        chat.attach(reference)
        #expect(chat.draft.attachments == [reference])
        #expect(try scope(service).drafts.load(nil).attachments.isEmpty)
        #expect(chat.canSend)
        chat.selectMode(.goal)
        #expect(!chat.canSend)
        chat.selectMode(nil)
        chat.selectProvider("codex")
        await chat.loadCatalog()
        #expect(!chat.canSend)
        #expect(chat.draft.attachments == [reference])
        chat.selectProvider("kernel")
        await chat.loadCatalog()
        await chat.send()
        let resumed = ConversationStore(scope: scope(service), session: nil, project: project)
        await resumed.loadCatalog()
        await resumed.send()
        let requests = await service.requests
        try #require(requests.count == 2)
        #expect(requests[0] == requests[1])
        #expect(requests[1].attachments == [reference])
        #expect(requests[1].text.isEmpty)
        #expect(resumed.title == "notes.txt")
        #expect(resumed.submittedText == "notes.txt")
    }

    @Test func photoImportRechecksModelAndDistinguishesReadFromStorageErrors() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        await service.interceptFirstUpload { _ in throw ServiceError.server(code: "unsupportedMediaType") }
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.uploads.add(name: "broken", to: chat, requiredKind: "image") {
            try PhotoAttachment.prepare(label: "broken", data: Data([0]))
        }
        chat.uploads.add(name: "photo", to: chat, requiredKind: "image") { ("photo.jpg", Data([1])) }
        chat.selectModel(chat.models.first)
        let deadline = ContinuousClock.now + .seconds(3)
        while chat.uploads.items.contains(where: { $0.failure == nil }) {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(chat.uploads.items.first?.failure == "无法读取所选文件。")
        let photo = try #require(chat.uploads.items.last)
        #expect(photo.failure == "当前模型不支持这些附件，请切换模型或移除附件。")
        #expect(await service.uploadCount == 0)
        chat.selectModel(nil)
        chat.uploads.retry(photo.id, in: chat)
        while chat.uploads.items.last?.failure == nil {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(chat.uploads.items.last?.failure == "电脑不支持此文件格式。")
        #expect(await service.uploadCount == 1)
        #expect(chat.draft.attachments.isEmpty)
    }

    @Test func cancelledPickerItemDoesNotBlockNextUploadOrRetry() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.uploads.add(name: "skip.txt", to: chat) { ("skip.txt", Data([1])) }
        chat.uploads.add(name: "one.txt", to: chat) { ("one.txt", Data([2])) }
        chat.uploads.add(name: "two.txt", to: chat) { ("two.txt", Data([3])) }
        chat.uploads.remove(try #require(chat.uploads.items.first?.id), in: chat)
        let deadline = ContinuousClock.now + .seconds(3)
        while chat.draft.attachments.isEmpty {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(chat.uploads.items.map(\.name) == ["one.txt"])
        #expect(chat.uploads.items.first?.failure != nil)
        #expect(chat.draft.attachments.first?.filename == "two.txt")
        #expect(await service.uploadCount == 2)
        chat.uploads.cancelAll()
        #expect(chat.canSend)
    }

    @Test func cancellingAtHalfProgressDiscardsLateSuccessAndKeepsNextFile() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let chat = ConversationStore(scope: scope(service), session: nil)
        let release = AsyncStream<Void>.makeStream()
        defer { release.continuation.finish() }
        let transfer = Task { for await _ in release.stream {} }
        let completed = AsyncStream<Void>.makeStream()
        await service.interceptFirstUpload { progress in
            progress?(1, 2)
            await transfer.value
            progress?(2, 2)
            completed.continuation.finish()
        }
        chat.uploads.add(name: "slow.txt", to: chat) { ("slow.txt", Data([1, 2])) }
        chat.uploads.add(name: "next.txt", to: chat) { ("next.txt", Data([3])) }
        let deadline = ContinuousClock.now + .seconds(5)
        while chat.uploads.items.first?.progress != 0.5 {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        let id = try #require(chat.uploads.items.first?.id)
        chat.uploads.remove(id, in: chat)
        while !chat.uploads.items.isEmpty {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        release.continuation.finish()
        for await _ in completed.stream {}
        #expect(await service.uploadCount == 2)
        #expect(chat.draft.attachments.map(\.filename) == ["next.txt"])
        #expect(try chat.scope.drafts.load(nil).attachments == chat.draft.attachments)
    }

    @Test func cancellingAnUnresponsivePickerImmediatelyAdvancesQueue() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let chat = ConversationStore(scope: scope(service), session: nil)
        let started = AsyncStream<Void>.makeStream()
        let release = AsyncStream<Void>.makeStream()
        defer { release.continuation.finish() }
        // An independently owned picker load does not inherit caller cancellation.
        let picker = Task { for await _ in release.stream {} }
        chat.uploads.add(name: "slow.txt", to: chat) {
            started.continuation.finish()
            await picker.value
            return ("slow.txt", Data([1]))
        }
        chat.uploads.add(name: "next.txt", to: chat) { ("next.txt", Data([2])) }
        for await _ in started.stream {}
        chat.uploads.remove(try #require(chat.uploads.items.first?.id), in: chat)
        let deadline = ContinuousClock.now + .seconds(3)
        while chat.uploads.items.first?.failure == nil {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(chat.uploads.items.map(\.name) == ["next.txt"])
        #expect(await service.uploadCount == 1)
        release.continuation.finish()
        await picker.value
        #expect(chat.draft.attachments.isEmpty)
    }

    @Test func providerChangeRevalidatesFilesWhilePreservingContent() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.setText("Keep this note")
        chat.attach(service.personal)
        let selected = try #require(chat.models.first)
        chat.selectModel(selected)
        chat.setEffort("high")
        chat.selectPermission(.fullAccess, confirmed: true)
        chat.selectProvider("codex")
        #expect(chat.draft.model == nil)
        #expect(chat.draft.effort == nil)
        #expect(chat.draft.permissionMode == nil)
        #expect(!chat.canSend)
        await chat.loadCatalog()
        #expect(chat.draft.text == "Keep this note")
        #expect(chat.draft.attachments == [service.personal])
        #expect(!chat.attachmentsCompatible)
        #expect(!chat.canSend)
        chat.removeAttachment(service.personal)
        #expect(chat.canSend)
    }

    @Test func logoutPreventsRetryFromReopeningSelectedFile() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let chat = ConversationStore(scope: scope(service), session: nil)
        chat.uploads.add(name: "private.txt", to: chat) { ("private.txt", Data([1])) }
        let deadline = ContinuousClock.now + .seconds(3)
        while chat.uploads.items.first?.failure == nil {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        let item = try #require(chat.uploads.items.first)
        try SessionDraftStore.removeAll(userID: "actor", root: root)
        chat.uploads.retry(item.id, in: chat)
        #expect(chat.uploads.items.first?.attempt == item.attempt)
        #expect(chat.uploads.items.first?.failure == item.failure)
        #expect(await service.uploadCount == 1)
    }

    @Test func uploadingBlocksSendAndRetryReusesOnlyThatItem() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.setText("Notes")
        chat.uploads.add(name: "note.txt", to: chat) { ("note.txt", Data([1])) }
        #expect(!chat.canSend)
        let deadline = ContinuousClock.now.advanced(by: .seconds(3))
        while chat.uploads.items.first?.failure == nil {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(!chat.canSend)
        let item = try #require(chat.uploads.items.first)
        chat.uploads.retry(item.id, in: chat)
        while !chat.uploads.items.isEmpty {
            try #require(ContinuousClock.now < deadline)
            await Task.yield()
        }
        #expect(await service.uploadCount == 2)
        #expect(chat.canSend)
        let file = try #require(chat.draft.attachments.first)
        #expect(file.id == "uploaded")
        chat.removeAttachment(file)
        #expect(try chat.scope.drafts.load(nil).attachments.isEmpty)
    }

    @Test func manualRefreshKeepsModelsUntilSuccessAndDiscardsThemOnProviderChange() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.selectProvider("codex")
        await chat.loadCatalog()
        let model = try #require(chat.models.first)
        chat.setText("Run tests")
        await service.onRefresh { @MainActor in
            #expect(chat.catalogLoading && !chat.canSend)
            #expect(chat.models == [model])
            throw ServiceError.network
        }
        await chat.loadCatalog(refresh: true)
        #expect(chat.catalogFailure != nil && !chat.canSend)
        #expect(chat.models == [model])
        await service.onRefresh {
            SessionCatalog(choices: [], permissionModes: [], defaultMode: nil)
        }
        await chat.loadCatalog(refresh: true)
        #expect(chat.catalogFailure == nil && chat.canSend)
        #expect(chat.models.isEmpty)
        await chat.loadCatalog()
        await service.onRefresh { @MainActor in
            #expect(chat.models == [model])
            chat.selectProvider("kernel")
            throw ServiceError.network
        }
        await chat.loadCatalog(refresh: true)
        #expect(chat.models.isEmpty && chat.catalogFailure == nil)
    }

    @Test func removedPermissionCanBeClearedWithoutDiscardingDraft() async {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.setText("Run tests")
        chat.selectPermission(.fullAccess, confirmed: true)
        await service.clearModes()
        await chat.loadCatalog()
        #expect(chat.hasUnavailablePermission && !chat.canSend)
        chat.selectPermission(nil)
        #expect(!chat.hasUnavailablePermission && chat.canSend)
        #expect(chat.draft.text == "Run tests" && chat.draft.permissionMode == nil)
    }

    @Test func providerChangeClearsAccessAndRestoringDraftRequiresFreshConfirmation() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture(admissions: [.success(.init(turnID: "turn", status: .accepted))])
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.setText("Run tests")
        #expect(chat.requiresAccessConfirmation(for: .approveForMe))
        #expect(chat.requiresAccessConfirmation(for: .fullAccess))
        chat.selectPermission(.approveForMe, confirmed: true)
        chat.selectPermission(.fullAccess)
        #expect(chat.draft.permissionMode == nil)
        chat.selectPermission(.fullAccess, confirmed: true)
        #expect(chat.canSend)
        chat.flush()
        let resumed = ConversationStore(scope: scope(service), session: nil)
        await resumed.loadCatalog()
        #expect(resumed.needsAccessConfirmation)
        #expect(!resumed.canSend)
        resumed.selectPermission(.fullAccess, confirmed: true)
        resumed.selectProvider("codex")
        await resumed.loadCatalog()
        #expect(resumed.draft.permissionMode == nil)
        #expect(resumed.permissionModes.isEmpty)
        await resumed.send()
        let request = try #require(await service.requests.first)
        #expect(request.permissionMode == nil)
        #expect(request.text == "Run tests")
    }

    @Test func inheritedFullAccessSendsWithoutConfirmationOrOverride() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture(admissions: [.success(.init(turnID: "turn", status: .accepted))])
        let chat = ConversationStore(scope: scope(service), session: nil)
        chat.setText("Run tests")
        await chat.loadCatalog()
        #expect(chat.canSend)
        await service.setDefaultMode(.fullAccess)
        await chat.loadCatalog()
        #expect(chat.draftPermissionMode == .fullAccess)
        #expect(!chat.needsAccessConfirmation)
        #expect(!chat.requiresAccessConfirmation(for: .fullAccess))
        #expect(!chat.requiresAccessConfirmation(for: .approveForMe))
        chat.selectPermission(.fullAccess)
        #expect(chat.draft.permissionMode == nil)
        #expect(chat.canSend)
        chat.selectPermission(.askForApproval)
        #expect(chat.requiresAccessConfirmation(for: nil))
        chat.selectPermission(nil)
        #expect(chat.draft.permissionMode == .askForApproval)
        chat.selectPermission(nil, confirmed: true)
        #expect(chat.draft.permissionMode == nil)
        await service.setDefaultMode(.askForApproval)
        await chat.loadCatalog()
        #expect(chat.draftPermissionMode == .askForApproval)
        await service.setDefaultMode(.fullAccess)
        await chat.send()
        let request = try #require(await service.requests.first)
        #expect(request.permissionMode == nil)
    }

    @Test func effortHighlightFollowsConfirmedSelectionAndCatalogReset() {
        let model = SessionModel(provider: "demo", modelID: "model", name: "Demo",
                                 efforts: ["low", "medium", "high", "xhigh", "max"], defaultEffort: "medium")
        let required = SessionModelChoice(model: model, toggle: false, reset: .required)
        #expect(required.effortOptions.count == 5)
        #expect(required.effortOptions.filter { required.isSelectedEffort($0, current: "xhigh") } == ["xhigh"])
        #expect(!required.effortOptions.contains { required.isSelectedEffort($0, current: nil) })
        for reset in [SessionModelChoice.Reset.inherit, .off] {
            let choice = SessionModelChoice(model: model, toggle: false, reset: reset)
            #expect(choice.effortOptions.filter { choice.isSelectedEffort($0, current: nil) } == [nil])
        }
        let toggle = SessionModelChoice(model: .init(provider: "demo", modelID: "toggle", name: "Toggle",
                                                    efforts: ["high"], defaultEffort: nil), toggle: true, reset: .off)
        #expect(toggle.effortOptions.filter { toggle.isSelectedEffort($0, current: "medium") } == ["high"])
    }

    @Test func manualRetryReplaysIdenticalAdmissionAfterRelaunch() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture(admissions: [.failure(.network), .success(.init(turnID: "turn", status: .accepted))])
        let first = ConversationStore(scope: scope(service), session: nil)
        await first.loadCatalog()
        first.selectProvider("codex")
        await first.loadCatalog()
        let model = try #require(first.models.first)
        first.selectModel(model)
        first.setEffort("high")
        first.setText("  résumé  ")
        await first.send()
        #expect(first.creating)
        #expect(first.draft.text == "  résumé  ")
        let resumed = ConversationStore(scope: scope(service), session: nil)
        await resumed.loadCatalog()
        #expect(await service.requests.count == 1)
        await resumed.send()
        let requests = await service.requests
        #expect(requests[0] == requests[1])
        #expect(requests[1].providerKind == "codex")
        #expect(requests[1].effort == "high")
        #expect(resumed.sessionID == requests[1].sessionID)
        #expect(try resumed.scope.drafts.load(nil) == SessionDraft())
    }

    @Test func providerChangeClearsIncompatibleChoicesAndAdmissionIdentity() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture(admissions: [.failure(.network), .failure(.network)])
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        let model = try #require(chat.models.first)
        chat.selectModel(model)
        chat.setText("Hello")
        await chat.send()
        chat.selectProvider("codex")
        #expect(chat.draft.model == nil)
        #expect(chat.draft.effort == nil)
        #expect(chat.draft.pending == nil)
        #expect(!chat.canSend)
        await chat.loadCatalog()
        await chat.send()
        let requests = await service.requests
        #expect(requests[0].requestID != requests[1].requestID)
        #expect(requests[0].sessionID != requests[1].sessionID)
        #expect(requests[1].text == "Hello")
    }

    @Test func stalePendingTurnCannotRouteReplacementDraftToOldSession() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture(admissions: [.success(.init(turnID: "t", status: .pending))],
                                     initial: .init(messages: [], completedTurnIDs: ["t"]))
        let old = ConversationStore(scope: scope(service), session: nil)
        await old.loadCatalog()
        old.selectPermission(.fullAccess, confirmed: true)
        old.setText("Pending")
        await old.send()
        let replacement = ConversationStore(scope: scope(service), session: nil)
        replacement.setText("New draft")
        replacement.flush()
        await old.observe()
        #expect(old.creating)
        #expect(old.draft == replacement.draft)
        #expect(old.submittedText == nil)
        #expect(old.needsAccessConfirmation)
        #expect(try old.scope.drafts.load(nil) == replacement.draft)
        #expect(await service.requests.count == 1)
    }

    @Test func pendingAdmissionReconcilesWithoutResending() async {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture(admissions: [.success(.init(turnID: "t", status: .pending))],
                                     initial: .init(messages: [], completedTurnIDs: ["t"]))
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.setText("Pending")
        await chat.send()
        #expect(chat.creating)
        #expect(chat.replyProgress == .confirming)
        await chat.observe()
        #expect(chat.replyProgress == nil)
        #expect(!chat.creating)
        #expect(chat.draft.pending == nil)
        #expect(await service.requests.count == 1)
    }

    @Test func existingConversationKeepsProviderAndObservesTerminalSnapshot() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let final = SessionSnapshot(messages: [.init(id: "a", role: .assistant, text: "Done")],
                                    completedTurnIDs: ["turn"])
        let service = SessionFixture(admissions: [.success(.init(turnID: "next", status: .accepted))],
                                     initial: .init(messages: [], activeTurnID: "turn"), updates: [final])
        let chat = ConversationStore(scope: scope(service), session: row)
        chat.selectProvider("kernel")
        #expect(chat.provider == "codex")
        chat.setText("Continue")
        #expect(!chat.canSend)
        await chat.observe()
        #expect(chat.snapshot == final)
        #expect(chat.canSend)
        #expect(chat.replyProgress == nil)
        await chat.send()
        #expect(chat.replyProgress == .waiting)
        let sent = try #require(await service.requests.first)
        #expect(sent.providerKind == nil)
        #expect(sent.sessionID == row.id)
        #expect(await service.stops.isEmpty)
    }

    @Test func accountAndComputerIsolationFencesLateSave() throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture()
        let first = scope(service).drafts
        var draft = SessionDraft()
        draft.text = "secret"
        try first.save(draft, for: nil)
        #expect(try scope(service, computer: "other").drafts.load(nil).text.isEmpty)
        #expect(try scope(service, user: "other").drafts.load(nil).text.isEmpty)
        #expect(try first.load("new").text.isEmpty)
        try SessionDraftStore.removeAll(userID: "actor", root: root)
        #expect(throws: CancellationError.self) { try first.save(draft, for: nil) }
        #expect(try scope(service).drafts.load(nil).text.isEmpty)
    }

    @Test func confirmedFailurePreservesDraftWithoutReplayingStart() async {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = SessionFixture(admissions: [.success(.init(turnID: "t", status: .failed))])
        let chat = ConversationStore(scope: scope(service), session: nil)
        await chat.loadCatalog()
        chat.setText("Keep this")
        await chat.send()
        let resumed = ConversationStore(scope: scope(service), session: nil)
        await resumed.loadCatalog()
        #expect(resumed.draft.text == "Keep this")
        #expect(!resumed.canSend)
        resumed.setText("Edited")
        #expect(resumed.draft.pending == nil)
        #expect(resumed.canSend)
    }

    @Test func interruptedObservationDoesNotStopRemoteWork() async {
        let service = SessionFixture(initial: .init(messages: [], activeTurnID: "running"))
        let chat = ConversationStore(scope: scope(service), session: row)
        let observation = Task { await chat.observe() }
        let deadline = ContinuousClock.now + .seconds(2)
        while chat.snapshot == nil && ContinuousClock.now < deadline { await Task.yield() }
        observation.cancel()
        await observation.value
        #expect(await service.stops.isEmpty)
        await chat.stop()
        #expect(await service.stops == ["running"])
        #expect(chat.snapshot?.activeTurnID == "running")
        #expect(chat.syncing)
    }

    @Test func staleAcknowledgementDoesNotClearNewerDraft() throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let storage = scope(SessionFixture()).drafts
        var draft = SessionDraft()
        draft.text = "newer"
        draft.pending = TurnSubmission(sessionID: row.id, requestID: "new", text: draft.text)
        try storage.save(draft, for: row.id)
        try storage.clear(row.id, matching: "old")
        #expect(try storage.load(row.id) == draft)
        try storage.clear(row.id, matching: "new")
        #expect(try storage.load(row.id) == SessionDraft())
    }

    @Test func listDeduplicatesAndRoutesUnavailable() async {
        let service = SessionFixture(pages: [.init(sessions: [row], nextCursor: "more"), .init(sessions: [row])])
        let list = SessionListStore(scope: scope(service))
        await list.reload()
        await list.reload(more: true)
        #expect(list.sessions == [row])
        list.search = "release"
        #expect(list.results.count == 1)
        list.activeOnly = true
        #expect(list.results.isEmpty)
        var offline = false
        let broken = SessionListStore(scope: scope(SessionFixture(listError: .unavailable)) { offline = true })
        await broken.reload()
        #expect(offline)
        #expect(broken.failure != nil)
    }
}

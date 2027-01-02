import AgentsFeature
import AutomationFeature
import ApprovalsFeature
import SessionStorage
import TalosModels
import Foundation
import Observation

private extension FollowUpServing {
    func visibleQueue(sessionID: String) async throws -> [UserQueueItem] {
        if let reader = self as? any UserQueueControlling {
            return try await reader.userQueuedInputs(sessionID: sessionID)
        }
        return try await queuedInputs(sessionID: sessionID).map { UserQueueItem(input: $0, canSteer: false) }
    }
}

@Observable @MainActor
final class ConversationStore {
    let scope: SessionScope
    let project: SessionProject?
    let projectID: String?
    var composerResponse: ComposerResponse?
    let preferenceReader = SessionPreferenceReader()
    let approval = ApprovalStore()
    let worktree = SessionWorktreeStore()
    private(set) var checkout: SessionCheckout?
    private(set) var checkoutFailure: String?
    private(set) var automation: AutomationStore?
    private(set) var submittedMode: AutomationMode?
    private(set) var sessionID: String?
    private(set) var title: String
    private(set) var openRequests = Set<String>()
    var outstanding: Bool { !openRequests.isEmpty }
    private(set) var snapshot: SessionSnapshot? {
        didSet {
            if primaryAgentID != nil, oldValue?.agentReceipts != snapshot?.agentReceipts {
                openRequests = TeamActivity.openRequests(snapshot?.agentReceipts ?? [])
            }
        }
    }
    private(set) var loadingHistory = false
    private(set) var historyFailure: String?
    private(set) var followUpPolicy: FollowUpRoute?
    private(set) var followUpReceipt: FollowUpReceipt?
    let steering = SteeringActions()
    private(set) var followUpFailure: String?
    private(set) var queue: [QueuedInput] = []
    private var steerableIDs = Set<String>()
    private(set) var changingQueue = false
    private var queueRead = 0
    private(set) var recalling = false
    private(set) var draft = SessionDraft()
    private(set) var providers: [AgentProvider] = []
    private(set) var models: [SessionModel] = []
    private(set) var permissionModes: [SessionPermissionMode] = []
    private(set) var defaultPermissionMode: SessionPermissionMode?
    private(set) var catalogReady = false
    private var confirmedMode: SessionPermissionMode?
    private(set) var defaultAttachmentKinds: [String] = []
    private(set) var existingAttachmentKinds: [String] = []
    let uploads = AttachmentUploads()
    private(set) var catalogLoading = false
    private(set) var catalogFailure: String?
    private(set) var draftFailure: String?
    private(set) var actionFailure: String?
    private(set) var commandReceipt: String?
    private(set) var timelineFailure: String?
    private(set) var sending = false
    private(set) var interrupting = false
    private(set) var reconnecting = false
    private(set) var syncing = false
    private(set) var refreshID = 0
    private(set) var submittedText: String?
    var canFork = false
    private var forking = false
    private var forkRequestIDs: [String: String] = [:]
    private var boundProvider: String?
    private(set) var acceptedTurnID: String?
    private var acceptedMessageID: String?
    private var catalogRevision = 0
    private var loadedDraft = false
    private var dirty = false
    @ObservationIgnored private var saveTask: Task<Void, Never>?

    var sideReadingPosition: String?
    let sides = SideChats()
    @ObservationIgnored weak var parent: ConversationStore?
    let root: SideRoot?
    var isSide: Bool { root != nil }
    let isStandard: Bool
    private(set) var inheritedModel: SessionModel?
    private(set) var inheritedEffort: String?
    let child: SessionChild?
    let primaryAgentID: String?

    init(scope: SessionScope, session: SessionSummary?, project: SessionProject? = nil,
         initialMode: AutomationMode? = nil, child: SessionChild? = nil, primaryAgentID: String? = nil,
         parent: ConversationStore? = nil, root: SideRoot? = nil, savedSide: SideChat? = nil) {
        self.parent = parent
        self.root = root
        isStandard = session == nil || session?.sessionKind == "standard"
        self.primaryAgentID = primaryAgentID
        self.child = child
        let owner = parent?.projectID ?? (session == nil ? project?.id : session?.projectID)
        if let root {
            self.scope = SessionScope(service: scope.service,
                drafts: scope.drafts.sideDrafts(rootID: root.id, generation: root.generation),
                computerName: scope.computerName, onUnauthorized: scope.onUnauthorized, onUnavailable: scope.onUnavailable)
        } else {
            self.scope = scope.scoped(projectID: owner)
        }
        self.project = project?.id == owner ? project : nil
        self.projectID = owner
        sessionID = savedSide?.id ?? child?.id ?? session?.id
        automation = child == nil ? session.map { AutomationStore(service: scope.service, sessionID: $0.id) } : nil
        boundProvider = root == nil ? session?.providerKind : "kernel"
        title = savedSide?.title ?? child?.path ?? session?.title ?? "新会话"
        if child == nil { restoreDraft() }
        if creating, let initialMode, draft.mode == nil, draft.pending == nil {
            selectMode(initialMode)
        }
    }

    func fork(at turnID: String) async throws -> SessionSummary {
        guard let sessionID, canFork, child == nil, primaryAgentID == nil,
              project?.available != false, project?.id == projectID, !forking,
              let manager = scope.management, snapshot?.completedTurnIDs.contains(turnID) == true,
              scope.drafts.isCurrent else { throw ServiceError.invalidRequest }
        try Task.checkCancellation()
        forking = true
        defer { forking = false }
        // If either the write or the child read loses its response, retry the same fork.
        let requestID = forkRequestIDs[turnID] ?? UUID().uuidString.lowercased()
        forkRequestIDs[turnID] = requestID
        do {
            let id = try await manager.fork(sessionID: sessionID, projectID: projectID,
                                            turnID: turnID, requestID: requestID)
            guard !Task.isCancelled, scope.drafts.isCurrent, self.sessionID == sessionID else { throw CancellationError() }
            let branch = try await scope.service.session(id: id)
            guard !Task.isCancelled, scope.drafts.isCurrent, self.sessionID == sessionID else { throw CancellationError() }
            guard branch.id == id, id != sessionID, branch.projectID == projectID else { throw ServiceError.forbidden }
            forkRequestIDs[turnID] = nil
            return branch
        } catch {
            _ = scope.explain(error, fallback: "")
            throw error
        }
    }

    var processPaused: Bool {
        interrupting || syncing || timelineFailure != nil ||
            snapshot?.executions.contains { $0.state == .cancelling } == true
    }

    var canSwitchScope: Bool {
        creating && !sending && uploads.items.isEmpty && draft.pending == nil && scope.drafts.isCurrent
    }

    func switching(to project: SessionProject?) -> ConversationStore? {
        guard canSwitchScope, project?.available != false, project?.id != projectID else { return nil }
        flush()
        guard !dirty else { return nil }
        return ConversationStore(scope: scope, session: nil, project: project)
    }

    var followUpRoute: FollowUpRoute? {
        guard !teamInputLocked, let followUpPolicy, snapshot?.activeTurnID != nil else { return nil }
        return snapshot?.acceptsSteering == true && draft.mode == nil ? followUpPolicy : .queue
    }

    struct QueueKey: Equatable {
        let session: String
        let turn: String?
        let revision: UInt64?
        let baseline: Int
        let acceptsSteering: Bool
    }

    private var baseline = 0
    private(set) var restoringTeamHistory = false
    private var refreshHandoffTurn: String?
    private var observation = 0

    var queueKey: QueueKey? {
        guard child == nil, let sessionID, let snapshot, !syncing else { return nil }
        return QueueKey(session: sessionID, turn: snapshot.activeTurnID,
                        revision: snapshot.queueRevision, baseline: baseline, acceptsSteering: snapshot.acceptsSteering)
    }

    func observeQueue() async {
        guard let key = queueKey else { return }
        // The ordinary session timeline stops between turns. Reconcile a pending queue
        // until the Computer starts the next turn or another client removes it.
        repeat {
            let previous = queue
            await refreshFollowUps()
            guard key.turn == nil, queueKey == key, followUpFailure == nil,
                  scope.drafts.isCurrent, !Task.isCancelled else { return }
            if !previous.isEmpty, previous != queue {
                refresh()
                return
            }
            guard !queue.isEmpty else { return }
            do { try await Task.sleep(for: .seconds(2)) } catch { return }
        } while queueKey == key
    }

    func refreshFollowUps() async {
        guard child == nil, let service = scope.service as? any FollowUpServing, let sessionID, snapshot != nil,
              scope.drafts.isCurrent else { return }
        queueRead += 1
        let operation = queueRead
        let turn = snapshot?.activeTurnID
        followUpFailure = nil
        do {
            let inputs = try await service.visibleQueue(sessionID: sessionID)
            guard !Task.isCancelled, scope.drafts.isCurrent, queueRead == operation else { return }
            queue = inputs.map(\.input)
            steerableIDs = []
            guard turn != nil else { followUpPolicy = nil; return }
            let policy: FollowUpRoute
            let canSteer: Bool
            if snapshot?.acceptsSteering == true, inputs.contains(where: \.canSteer),
               let controller = service as? any UserQueueControlling {
                (policy, canSteer) = try await controller.followUpOptions(provider: provider)
            } else {
                policy = try await service.followUpRoute(provider: provider)
                canSteer = false
            }
            guard !Task.isCancelled, scope.drafts.isCurrent, queueRead == operation, turn == snapshot?.activeTurnID else { return }
            followUpPolicy = policy
            if canSteer, snapshot?.acceptsSteering == true {
                steerableIDs = Set(inputs.filter(\.canSteer).map { $0.input.id })
            }
        } catch {
            guard !Task.isCancelled, scope.drafts.isCurrent, queueRead == operation else { return }
            followUpPolicy = nil
            followUpFailure = scope.explain(error, fallback: "无法读取消息队列或追问设置。")
        }
    }

    var canRecall: Bool {
        child == nil && project?.available != false && snapshot != nil && scope.drafts.isCurrent &&
            !recalling && !changingQueue && !sending && !syncing && !approval.submitting && !interrupting && timelineFailure == nil
    }

    var supportsQueueActions: Bool { scope.service is any UserQueueControlling }

    var canStartQueuedInput: Bool {
        guard let snapshot else { return false }
        return snapshot.activeTurnID == nil && !snapshot.waitingForInput && snapshot.pendingAction == nil
            && acceptedTurnID == nil && draft.pending == nil
    }

    func steerTurn(for input: QueuedInput) -> String? {
        guard !teamInputLocked, snapshot?.runningCompaction == nil, snapshot?.acceptsSteering == true, steerableIDs.contains(input.id) else { return nil }
        return snapshot?.activeTurnID
    }

    func changeQueue(_ input: QueuedInput, action: UserQueueAction) async -> Bool {
        guard canRecall, let service = scope.service as? any UserQueueControlling,
              let sessionID, let index = queue.firstIndex(of: input), !Task.isCancelled else { return false }
        switch action {
        case .swap(let other):
            guard let adjacent = queue.firstIndex(of: other), abs(index - adjacent) == 1 else { return false }
        case .steer(let turn):
            guard steerTurn(for: input) == turn else { return false }
        case .start:
            guard canStartQueuedInput else { return false }
        case .edit: break
        }
        changingQueue = true
        defer { changingQueue = false }
        actionFailure = nil
        followUpReceipt = nil
        do {
            try await service.changeQueuedInput(sessionID: sessionID, input: input, action: action)
            guard !Task.isCancelled, scope.drafts.isCurrent, self.sessionID == sessionID else { return false }
            await refreshFollowUps()
            if action == .start { refresh() }
            return true
        } catch {
            guard !Task.isCancelled, scope.drafts.isCurrent, self.sessionID == sessionID else { return false }
            actionFailure = scope.explain(error, fallback: "未能确认操作结果，请核对消息队列。")
            await refreshFollowUps()
            if action == .start { refresh() }
            return false
        }
    }

    func recall(_ input: QueuedInput) async {
        guard canRecall, queue.contains(input), let service = scope.service as? any FollowUpServing,
              let sessionID, !Task.isCancelled else { return }
        recalling = true
        defer { recalling = false }
        actionFailure = nil
        followUpReceipt = nil
        do {
            // A different client may have edited or started the selected message.
            let latest = try await service.visibleQueue(sessionID: sessionID)
            guard !Task.isCancelled, scope.drafts.isCurrent, self.sessionID == sessionID else { return }
            guard latest.contains(where: { $0.input == input }), queue.contains(input) else {
                await refreshFollowUps()
                actionFailure = "队列已变更，请核对最新消息。"
                return
            }
            _ = try await service.deleteQueuedInput(sessionID: sessionID, messageID: input.id)
            guard !Task.isCancelled, scope.drafts.isCurrent, self.sessionID == sessionID else { return }
            queueRead += 1
            queue.removeAll { $0.id == input.id }
            await refreshFollowUps()
        } catch {
            guard !Task.isCancelled, scope.drafts.isCurrent, self.sessionID == sessionID else { return }
            actionFailure = scope.explain(error, fallback: "未能确认撤回结果，请核对消息队列和会话记录。")
            await refreshFollowUps()
        }
    }

    func loadOlder() async {
        guard !loadingHistory, let sessionID, let current = snapshot, let cursor = current.olderCursor,
              let service = scope.service as? any SessionHistoryServing, scope.drafts.isCurrent else { return }
        loadingHistory = true
        historyFailure = nil
        defer { loadingHistory = false }
        do {
            let page = try await service.olderHistory(sessionID: sessionID, cursor: cursor)
            guard !Task.isCancelled, scope.drafts.isCurrent, let latest = snapshot,
                  latest.olderCursor == cursor, latest.historyGeneration == current.historyGeneration else { return }
            guard page.historyGeneration == latest.historyGeneration, page.olderCursor != cursor,
                  Set(page.completedTurnIDs).isDisjoint(with: latest.completedTurnIDs)
            else { refresh(); return }
            snapshot = latest.prepending(page, turns: page.completedTurnIDs)
        } catch {
            guard !Task.isCancelled, scope.drafts.isCurrent else { return }
            historyFailure = scope.explain(error, fallback: "无法读取更早的消息。")
        }
    }

    var context: String { [project?.name, scope.computerName].compactMap { $0 }.joined(separator: " · ") }
    var creating: Bool { sessionID == nil && !isSide }
    var usesDraftSettings: Bool { creating || isSide }
    private var draftSubmitted = false
    var provider: String { boundProvider ?? draft.provider }
    var providerName: String {
        providers.first { $0.id == provider }?.name ??
            ["kernel": "Talos", "codex": "Codex", "claude": "Claude Code",
             "antigravity": "Antigravity", "pi": "Pi"][provider] ?? provider
    }

    var draftPermissionMode: SessionPermissionMode? {
        draft.permissionMode ?? defaultPermissionMode
    }

    var needsAccessConfirmation: Bool {
        // Inheritance leaves the wire override unset, even when the Computer grants full access.
        guard usesDraftSettings, let mode = draft.permissionMode, confirmedMode != mode else { return false }
        let baseline = defaultPermissionMode ?? .askForApproval
        return mode == .fullAccess || (mode == .approveForMe && baseline == .askForApproval)
    }

    func requiresAccessConfirmation(for mode: SessionPermissionMode?) -> Bool {
        let target = mode ?? defaultPermissionMode
        if target == draftPermissionMode { return mode != nil && needsAccessConfirmation }
        let baseline = needsAccessConfirmation ? defaultPermissionMode : draftPermissionMode
        return target == .fullAccess || (target == .approveForMe && baseline != .fullAccess)
    }

    func selectPermission(_ mode: SessionPermissionMode?, confirmed: Bool = false) {
        guard usesDraftSettings, !sending, scope.drafts.isCurrent, catalogReady,
              mode.map(permissionModes.contains) ?? true,
              mode == nil || mode != draftPermissionMode || needsAccessConfirmation,
              confirmed || !requiresAccessConfirmation(for: mode) else { return }
        if draft.permissionMode != mode {
            draft.permissionMode = mode
            edit()
        }
        // A deliberate downgrade from full access is also valid for this draft.
        confirmedMode = mode
    }

    var hasUnavailablePermission: Bool {
        draft.permissionMode.map { !permissionModes.contains($0) } ?? false
    }

    private var draftChoicesValid: Bool {
        catalogReady && !catalogLoading && catalogFailure == nil && !needsAccessConfirmation &&
            providers.contains(where: { $0.id == provider }) &&
            !hasUnavailablePermission
    }

    var attachmentKinds: [String] {
        guard usesDraftSettings else { return existingAttachmentKinds }
        guard let model = draft.model else { return defaultAttachmentKinds }
        return models.first(where: { $0.id == model.id })?.attachmentKinds ?? []
    }

    var attachmentsCompatible: Bool {
        draft.attachments.allSatisfy { attachmentKinds.contains($0.kind) }
    }

    func updateAttachmentKinds(_ kinds: [String]) {
        guard !creating else { return }
        existingAttachmentKinds = kinds
    }

    func attach(_ file: SessionAttachment) {
        guard loadedDraft, !sending, project?.available != false, scope.drafts.owns(file),
              !draft.attachments.contains(where: { $0.id == file.id }) else { return }
        draft.attachments.append(file)
        edit()
        flush()
    }

    func removeAttachment(_ file: SessionAttachment) {
        guard !sending, scope.drafts.isCurrent, draft.attachments.contains(file) else { return }
        draft.attachments.removeAll { $0.id == file.id }
        edit()
        flush()
    }

    private var teamInputLocked: Bool {
        primaryAgentID != nil && (snapshot?.waitingForInput == true || snapshot?.pendingAction != nil ||
            approval.acknowledged || snapshot?.cancellationRequested == true)
    }

    func loadSidePreferences(_ service: any SessionPreferencesServing) async {
        guard let root, scope.drafts.isCurrent else { return }
        catalogRevision += 1
        let revision = catalogRevision
        catalogLoading = true
        catalogFailure = nil
        defer { if revision == catalogRevision { catalogLoading = false } }
        do {
            let current = try await preferenceReader.read(service, sessionID: root.id, provider: provider)
            guard revision == catalogRevision, !Task.isCancelled else { return }
            configureSide(current)
        } catch {
            guard revision == catalogRevision, !Task.isCancelled, scope.drafts.isCurrent else { return }
            catalogFailure = scope.explain(error, fallback: "暂时无法读取模型列表。")
        }
    }

    func configureSide(_ preferences: SessionPreferences) {
        guard let root, preferences.sessionID == root.id, scope.drafts.isCurrent else { return }
        let saved = parent?.sides.rows.first { $0.id == sessionID }
        models = preferences.models.map(\.model)
        let selection = saved?.model ?? preferences.selected
        inheritedModel = models.first { $0.id == selection.id } ?? selection
        inheritedEffort = saved == nil ? preferences.effort : saved?.effort
        defaultAttachmentKinds = inheritedModel?.attachmentKinds ?? []
        permissionModes = preferences.permissionModes
        defaultPermissionMode = saved?.permission ?? preferences.effectiveMode
        catalogReady = true
    }

    var canSend: Bool {
        if Self.sideQuestion(draft.text) != nil { return canOpenSide }
        if let root {
            guard parent?.sideRoot == root else { return false }
            if snapshot?.activeTurnID == nil && (needsAccessConfirmation || hasUnavailablePermission) { return false }
        }
        guard child == nil, !teamInputLocked, snapshot?.runningCompaction == nil else { return false }
        let hasText = !draft.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        guard project?.available != false, loadedDraft, draft.failed != true,
              hasText || (!draft.attachments.isEmpty && draft.mode == nil),
              uploads.items.isEmpty, attachmentsCompatible,
              !sending, !recalling, !changingQueue, !interrupting, !approval.submitting, !syncing, draft.pending?.followUpTurnID == nil,
              acceptedTurnID == nil, scope.drafts.isCurrent
        else { return false }
        if snapshot?.activeTurnID != nil {
            guard primaryAgentID == nil || draft.attachments.isEmpty else { return false }
            return followUpRoute != nil && draft.pending == nil && timelineFailure == nil
        }
        if creating && !draftChoicesValid { return false }
        if draft.pending == nil, draft.gitPlacement != nil, checkout == nil { return false }
        if draft.pending != nil {
            return draft.pendingTurnID == nil || timelineFailure != nil
        }
        guard timelineFailure == nil else { return false }
        if !creating { return snapshot != nil || (isSide && sessionID == nil) }
        return true
    }

    func retryDraft() {
        if !loadedDraft {
            restoreDraft()
            refresh()
        }
        else { flush() }
    }

    private func restoreDraft() {
        do {
            draft = try scope.drafts.load(sessionID)
            loadedDraft = true
            draftFailure = nil
        } catch {
            draftFailure = "无法读取本地草稿，请解锁设备后重试。"
        }
    }

    func canStart(_ mode: AutomationMode) -> Bool {
        guard !isSide, primaryAgentID == nil, project?.available != false else { return false }
        guard !creating else { return true }
        return (mode == .goal ? automation?.canStartGoal : automation?.canStartLoop) == true
    }

    func loadProjectCheckout() async {
        guard creating, let project, project.available, scope.drafts.isCurrent,
              let service = scope.service as? any SessionGitServing else { return }
        do {
            let result = try await service.projectCheckout(projectID: project.id)
            guard !Task.isCancelled, creating, scope.drafts.isCurrent else { return }
            checkout = result
            checkoutFailure = nil
        } catch {
            guard !Task.isCancelled, creating, scope.drafts.isCurrent else { return }
            checkout = nil
            checkoutFailure = scope.explain(error, fallback: "无法读取 Git 分支。")
        }
    }

    func selectPlacement(_ placement: SessionGitPlacement?) {
        guard creating, loadedDraft, project?.available == true, !sending, scope.drafts.isCurrent,
              placement != draft.gitPlacement, placement == nil || checkout != nil else { return }
        draft.gitPlacement = placement
        edit()
    }

    func selectMode(_ mode: AutomationMode?) {
        guard loadedDraft, !sending, draft.mode != mode else { return }
        if let mode, !canStart(mode) { return }
        draft.mode = mode
        actionFailure = nil
        edit()
    }

    func setText(_ text: String) {
        guard loadedDraft, !sending, text != draft.text else { return }
        draft.text = text
        edit()
    }

    func selectProvider(_ id: String) {
        guard creating, !sending, provider != id, providers.contains(where: { $0.id == id }) else { return }
        catalogRevision += 1
        catalogFailure = nil
        models = []
        catalogLoading = true
        catalogReady = false
        confirmedMode = nil
        defaultPermissionMode = nil
        permissionModes = []
        defaultAttachmentKinds = []
        draft.permissionMode = nil
        draft.provider = id
        draft.model = nil
        draft.effort = nil
        edit()
    }

    func selectModel(_ model: SessionModel?) {
        guard usesDraftSettings, !sending, draft.model != model, model == nil || models.contains(where: { $0 == model }) else { return }
        draft.model = model
        draft.effort = model?.defaultEffort
        catalogFailure = nil
        edit()
    }

    func setEffort(_ effort: String) {
        guard usesDraftSettings, !sending, draft.effort != effort, draft.model?.efforts.contains(effort) == true else { return }
        draft.effort = effort
        edit()
    }

    private func edit() {
        commandReceipt = nil
        followUpReceipt = nil
        if draft.pending != nil {
            confirmedMode = nil
            actionFailure = draft.failed == true ? nil : "上条消息可能已经送达，修改后将作为新消息发送。"
            if creating { timelineFailure = nil }
            if draft.pendingTurnID != nil { refresh() }
        }
        draft.edit()
        dirty = true
        saveTask?.cancel()
        saveTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled else { return }
            self?.flush()
        }
    }

    /// Invalidate pending autosaves before the view disappears after a confirmed deletion.
    func clearDeletedSessionDraft(_ id: String) throws {
        guard child == nil, sessionID == id, scope.drafts.isCurrent else { throw CancellationError() }
        saveTask?.cancel()
        dirty = false
        try scope.drafts.removeSession(id)
    }

    func flush() {
        guard child == nil else { return }
        saveTask?.cancel()
        guard dirty, scope.drafts.isCurrent else { return }
        do {
            try scope.drafts.save(draft, for: sessionID)
            dirty = false
            draftFailure = nil
        } catch {
            draftFailure = "无法保存草稿，请检查本机空间后重试。"
        }
    }

    func loadCatalog(refresh: Bool = false) async {
        guard creating, scope.drafts.isCurrent else { return }
        catalogRevision += 1
        let revision = catalogRevision
        let selected = provider
        catalogReady = false
        catalogLoading = true
        catalogFailure = nil
        if !refresh { models = [] }
        defer { if revision == catalogRevision { catalogLoading = false } }
        do {
            // On a known provider, overlap the two remote reads. Always revalidate
            // availability and permissions before accepting a selection or sending.
            let catalogService = scope.service as? any SessionCatalogServing
            let prewarmHint = project == nil && primaryAgentID == nil ? "draft" : nil
            let known = providers.contains { $0.id == selected }
            async let prefetched = known ? catalogService?.sessionCatalog(provider: selected, refresh: refresh, prewarm: prewarmHint) : nil
            let choices = try await scope.service.providers()
            guard revision == catalogRevision, creating, !Task.isCancelled, scope.drafts.isCurrent else { return }
            providers = choices
            guard choices.contains(where: { $0.id == selected }) else {
                catalogFailure = "此电脑上暂时无法使用所选 Agent Provider。"
                return
            }
            let catalog: [SessionModel]
            let permissions: [SessionPermissionMode]
            let defaultMode: SessionPermissionMode?
            let attachmentKinds: [String]
            if let service = catalogService {
                let result: SessionCatalog
                if let early = try await prefetched {
                    result = early
                } else {
                    result = try await service.sessionCatalog(provider: selected, refresh: refresh, prewarm: prewarmHint)
                }
                catalog = result.choices.map(\.model)
                permissions = result.permissionModes
                defaultMode = result.defaultMode
                attachmentKinds = result.defaultAttachmentKinds
            } else {
                catalog = try await scope.service.models(provider: selected)
                permissions = []
                defaultMode = nil
                attachmentKinds = []
            }
            guard revision == catalogRevision, creating, !Task.isCancelled, scope.drafts.isCurrent else { return }
            models = catalog
            if defaultPermissionMode != defaultMode || permissionModes != permissions {
                confirmedMode = nil
            }
            defaultAttachmentKinds = attachmentKinds
            permissionModes = permissions
            defaultPermissionMode = defaultMode
            catalogReady = true
            if let model = draft.model, !models.contains(model) {
                if let updated = models.first(where: { $0.id == model.id }),
                   updated.efforts == model.efforts, updated.defaultEffort == model.defaultEffort,
                   updated.providerManaged == model.providerManaged {
                    // Refresh display/input metadata without changing a persisted admission.
                    if draft.pending == nil { draft.model = updated }
                } else {
                    catalogFailure = "模型配置已变化，请重新选择模型。"
                }
            }
        } catch {
            guard revision == catalogRevision, creating, !Task.isCancelled, scope.drafts.isCurrent else { return }
            catalogFailure = scope.explain(error, fallback: "暂时无法读取模型列表。")
        }
    }

    /// The server reserves a primary session ID before the first agent message.
    /// Use the normal existing-session admission and draft path for that exact ID.
    func prepareFirstContact() {
        guard sessionID != nil, snapshot == nil, acceptedTurnID == nil, draft.pendingTurnID == nil else { return }
        snapshot = SessionSnapshot(messages: [])
        syncing = false
        timelineFailure = nil
    }

    func renameSession(_ name: String, id: String) async throws {
        guard sessionID == id, child == nil, scope.drafts.isCurrent,
              let manager = scope.management else { throw ServiceError.invalidRequest }
        let saved = try await manager.renameSession(name, sessionID: id, projectID: projectID)
        syncTitle(saved, id: id)
    }

    func syncTitle(_ saved: String, id: String) {
        guard sessionID == id, scope.drafts.isCurrent, child == nil else { return }
        title = saved
    }

    func refreshTeamHistory(requestID: String? = nil) {
        if let requestID {
            refreshHandoffTurn = snapshot?.agentReceipts.first {
                $0.kind == "handoff" && $0.requestID == requestID
            }?.turnID
        }
        guard primaryAgentID != nil, snapshot != nil, !syncing, !sending, !interrupting else { return }
        // A background branch can finish without another foreground event.
        // Reconnect without disabling the composer or dropping a queued input.
        refreshID += 1
    }

    func refresh() {
        reconnecting = false
        refreshID += 1
        syncing = sessionID != nil
    }

    func leaveDraftIfUnsent() {
        guard creating, !draftSubmitted, project == nil, primaryAgentID == nil, provider != "kernel",
              let service = scope.service as? any SessionCatalogServing else { return }
        Task { await service.leaveDraftPrewarm() }
    }

    func send() async {
        guard child == nil else { return }
        guard canSend else { return }
        if let question = Self.sideQuestion(draft.text) {
            openSide(question: question)
            return
        }
        let destination = sessionID
        let activeTurn = snapshot?.activeTurnID
        let expectedRoute = followUpRoute
        followUpReceipt = nil
        sending = true
        actionFailure = nil
        defer { sending = false }
        // An inherited Computer default may have changed since the composer was opened.
        if creating, scope.service is any SessionCatalogServing {
            await loadCatalog()
            guard !Task.isCancelled, scope.drafts.isCurrent, draftChoicesValid, attachmentsCompatible else { return }
        }
        let request: TurnSubmission
        if let pending = draft.pending {
            request = pending
        } else {
            let text = draft.text.trimmingCharacters(in: .whitespacesAndNewlines)
            var activation: AutomationActivation?
            if !isSide, primaryAgentID == nil, draft.mode != nil || text.hasPrefix("/") {
                do {
                    let resolved = try await scope.service.resolveSubmission(text: text, mode: draft.mode)
                    guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                    switch resolved {
                    case .message(let value):
                        activation = value
                    case .clearGoal, .stopLoop:
                        guard let automation, sessionID == destination, draft.mode == nil, draft.attachments.isEmpty else {
                            throw ActivationError.managementCommand
                        }
                        let confirmed = await automation.cancelResolved(resolved)
                        guard !Task.isCancelled, scope.drafts.isCurrent, sessionID == destination else { return }
                        guard confirmed else {
                            actionFailure = automation.notice ?? "未能确认操作结果，请核对最新状态。"
                            return
                        }
                        draft.text = ""
                        edit()
                        flush()
                        commandReceipt = resolved == .clearGoal ? "Goal · 已清除" : "Loop · 已停止"
                        return
                    }
                    guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                    if let activation, !canStart(activation.mode) {
                        actionFailure = "请先检查本会话的 Goal 或 Loop 状态，再试一次。"
                        return
                    }
                } catch ActivationError.managementCommand {
                    actionFailure = "请在会话的任务按钮或自动化列表中管理 Goal 和 Loop。"
                    return
                } catch ActivationError.conflictingMode {
                    actionFailure = "命令与所选模式不一致，请移除模式或修改命令。"
                    return
                } catch ActivationError.missingSystemSkill {
                    actionFailure = "这台电脑没有启用相应的系统技能，请检查电脑端设置。"
                    return
                } catch {
                    actionFailure = scope.explain(error, fallback: "无法确认任务模式，消息尚未发送。")
                    return
                }
            }
            if let activeTurn {
                guard let service = scope.service as? any FollowUpServing else { return }
                do {
                    let updated = try await service.followUpRoute(provider: provider)
                    guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                    followUpPolicy = updated
                } catch {
                    actionFailure = scope.explain(error, fallback: "无法读取消息队列或追问设置。")
                    return
                }
                guard snapshot?.runningCompaction == nil, snapshot?.activeTurnID == activeTurn, expectedRoute == followUpRoute else {
                    actionFailure = "任务状态或追问设置已变化，请核对后发送。"
                    return
                }
            }
            let applySettings = usesDraftSettings && activeTurn == nil
            request = TurnSubmission(
                sessionID: destination ?? root?.id ?? UUID().uuidString.lowercased(),
                requestID: UUID().uuidString.lowercased(), text: text,
                providerKind: creating ? provider : nil,
                model: applySettings ? draft.model : nil, effort: applySettings ? draft.effort : nil,
                projectID: projectID, gitPlacement: creating ? draft.gitPlacement : nil,
                activation: activation, permissionMode: applySettings ? draft.permissionMode : nil,
                attachments: draft.attachments, followUpTurnID: activeTurn
            )
            draft.pending = request
            dirty = true
        }
        flush()
        guard !dirty, !Task.isCancelled, scope.drafts.isCurrent else { return }
        do {
            if request.followUpTurnID != nil {
                guard let service = scope.service as? any FollowUpServing, let expectedRoute else { return }
                let route: FollowUpRoute = request.activation == nil ? expectedRoute : .queue
                let receipt: FollowUpReceipt
                if let root {
                    guard parent?.sideRoot == root, let sides = service as? any SideChatServing else { return }
                    receipt = try await sides.followUpSide(rootID: root.id, submission: request, route: route)
                } else {
                    receipt = try await service.followUp(request, route: route)
                }
                guard scope.drafts.isCurrent else { return }
                guard consumeReceipt(request) else { return }
                var next = SessionDraft()
                if isSide {
                    next.model = draft.model
                    next.effort = draft.effort
                    next.permissionMode = draft.permissionMode
                }
                draft = next
                if case .queued = receipt {
                    // A queue receipt can contain scheduled messages without their source.
                    // Keep the live timeline attached and read back only the user queue.
                    await refreshFollowUps()
                    followUpReceipt = .queued(queue)
                } else {
                    followUpReceipt = receipt
                    refresh()
                }
                return
            }
            if let root {
                guard let service = scope.service as? any SideChatServing, parent?.sideRoot == root else { return }
                let reply = try await service.askSide(rootID: root.id, sideID: destination, submission: request)
                guard scope.drafts.isCurrent, parent?.sideRoot == root, reply.sessionID != root.id,
                      destination == nil || destination == reply.sessionID else { return }
                admit(request, turnID: reply.turnID, messageID: nil, sideID: reply.sessionID)
                parent?.sides.admitted(reply.sessionID)
                return
            }
            let response: TurnAdmission
            if let primaryAgentID {
                guard let service = scope.service as? any AgentTeamServing,
                      request.sessionID == sessionID,
                      request.activation == nil, request.projectID == nil else { throw ServiceError.invalidRequest }
                if request.attachments.isEmpty {
                    let admission = try await service.sendAgent(agentID: primaryAgentID, text: request.text,
                                                                requestID: request.requestID)
                    guard admission.sessionID == request.sessionID else { throw ServiceError.forbidden }
                    response = admission.turn
                } else {
                    guard let primary = service as? any AgentPrimaryServing else { throw ServiceError.unavailable }
                    response = try await primary.sendAgentFiles(request, provider: provider, agentID: primaryAgentID)
                }
            } else {
                draftSubmitted = creating
                response = try await scope.service.start(request)
            }
            guard scope.drafts.isCurrent else { return }
            switch response.status {
            case .accepted:
                admit(request, turnID: response.turnID, messageID: response.messageID)
            case .pending:
                guard (try scope.drafts.load(destination)).pending?.requestID == request.requestID else { return }
                draft.pendingTurnID = response.turnID
                draft.pendingMessageID = response.messageID
                dirty = true
                flush()
                refresh()
            case .failed, .failedNoFirstEvent:
                draftSubmitted = false
                guard (try scope.drafts.load(destination)).pending?.requestID == request.requestID else { return }
                draft.failed = true
                draft.pendingTurnID = nil
                draft.pendingMessageID = nil
                dirty = true
                flush()
                actionFailure = "本次执行未能启动。请在电脑端重试，或修改消息后重新发送。"
            }
        } catch {
            draftSubmitted = false
            if request.followUpTurnID != nil {
                _ = scope.explain(error, fallback: "")
                refresh()
            } else {
                actionFailure = scope.explain(error, fallback: "尚未确认送达，请检查连接后重试。")
            }
        }
    }

    private func consumeReceipt(_ request: TurnSubmission) -> Bool {
        guard draft.pending?.requestID == request.requestID else { return false }
        actionFailure = nil
        do {
            guard try scope.drafts.clear(sessionID, matching: request.requestID) else {
                // Another composer replaced the draft while the request was in flight.
                confirmedMode = nil
                restoreDraft()
                refresh()
                return false
            }
        } catch {
            actionFailure = "消息已送达，但未能清除本地草稿。"
        }
        return true
    }

    private func admit(_ request: TurnSubmission, turnID: String, messageID: String?, sideID: String? = nil) {
        guard consumeReceipt(request) else { return }
        if let sideID {
            if sessionID == nil { title = String(displayText(request).prefix(64)) }
            sessionID = sideID
            if let model = request.model {
                inheritedModel = model
                inheritedEffort = request.effort
                defaultAttachmentKinds = model.attachmentKinds
            }
            if let mode = request.permissionMode { defaultPermissionMode = mode }
        } else if creating {
            sessionID = request.sessionID
            automation = AutomationStore(service: scope.service, sessionID: request.sessionID)
            title = String(displayText(request).prefix(40))
            boundProvider = request.providerKind
        }
        draft = SessionDraft()
        dirty = false
        // The foreground subscription may have delivered the message before
        // the HTTP admission returned. In that case no local echo is needed.
        if snapshot?.hasPublishedPrompt(turnID, messageID: messageID) != true {
            acceptedMessageID = messageID
            acceptedTurnID = turnID
            submittedMode = request.activation?.mode
            submittedText = displayText(request)
        }
        catalogFailure = nil
        refresh()
    }

    func displayText(_ request: TurnSubmission) -> String {
        let text = request.activation?.prompt ?? request.text
        return ([text] + request.attachments.map(\.filename)).filter { !$0.isEmpty }.joined(separator: "\n")
    }

    func respond(to action: PendingAction, with response: ActionResponse) async {
        guard child == nil else { return }
        guard !Task.isCancelled, project?.available != false, !syncing, !sending, !interrupting,
              timelineFailure == nil, scope.drafts.isCurrent,
              sessionID == action.sessionID, snapshot?.activeTurnID == action.turnID else { return }
        let submitted = await approval.submit(action, response: response, service: scope.service)
        guard submitted, scope.drafts.isCurrent else { return }
        if let error = approval.error {
            _ = scope.explain(error, fallback: "")
        }
        refresh()
    }

    func stop() async {
        guard child == nil else { return }
        guard project?.available != false, let id = sessionID, let turn = snapshot?.activeTurnID,
              primaryAgentID == nil || teamStopTurnID == turn,
              !sending, !interrupting, !approval.submitting, !syncing, scope.drafts.isCurrent else { return }
        interrupting = true
        actionFailure = nil
        defer { interrupting = false }
        do {
            try await scope.service.interrupt(sessionID: id, turnID: turn)
        } catch {
            actionFailure = scope.explain(error, fallback: "无法确认是否已停止，请检查任务状态。")
        }
        refresh()
    }

    /// The view owns this task. Leaving or backgrounding cancels only the observation.
    func observe(keepListening: Bool = false) async {
        guard !Task.isCancelled else { return }
        observation += 1
        let token = observation
        reconnecting = false
        defer { if token == observation { reconnecting = false } }
        let revision = refreshID
        let id = sessionID ?? draft.pending?.sessionID
        guard let id, sessionID != nil || draft.pendingTurnID != nil else { return }
        func valid() -> Bool { !Task.isCancelled && scope.drafts.isCurrent && revision == refreshID && observation == token }
        timelineFailure = nil
        let liveTeam = keepListening && primaryAgentID != nil
        var attempt = 0
        while attempt <= 3 || keepListening {
            guard valid() else { return }
            do {
                if !keepListening || snapshot == nil { syncing = true }
                var current = try await scope.service.snapshot(sessionID: id)
                guard valid() else { return }
                if liveTeam, let turn = refreshHandoffTurn, let history = scope.service as? any SessionHistoryServing {
                    current = try await current.refreshHandoff(turn: turn, sessionID: id, service: history)
                    guard valid() else { return }
                    refreshHandoffTurn = nil
                }
                // A newly listed child can precede its first Turn in history. Retry the
                // baseline before deciding this is an idle Session with no stream.
                let awaitingChild = child?.status.active == true && current.activeTurnID == nil
                    && current.completedTurnIDs.isEmpty && current.messages.isEmpty && attempt < 3
                syncing = false
                if awaitingChild {
                    attempt += 1
                    try await Task.sleep(for: .milliseconds(350 * attempt))
                    continue
                }
                restoringTeamHistory = liveTeam && (reconnecting || snapshot == nil || attempt > 0)
                reconnecting = false
                baseline += 1
                timelineFailure = nil
                receive(current)
                guard valid() else { return }
                // Admission can precede history. Re-read the baseline during that gap
                // instead of waiting on a stream that may never produce a frame.
                let awaitingAdmission = acceptedTurnID != nil || draft.pendingTurnID != nil
                guard keepListening || current.activeTurnID != nil || awaitingAdmission else { return }
                if current.activeTurnID != nil || (keepListening && !awaitingAdmission) {
                    for try await update in scope.service.updates(sessionID: id, after: current.lastEventID, keepListening: keepListening) {
                        guard valid() else { return }
                        if keepListening && attempt > 0 && update != snapshot { attempt = 0 }
                        restoringTeamHistory = false
                        receive(update)
                        if !keepListening && update.activeTurnID == nil {
                            if acceptedTurnID == nil && draft.pendingTurnID == nil { return }
                            break
                        }
                    }
                }
                guard valid() else { return }
                // Admission gaps and clean idle EOFs require another read, not a connection warning.
                if keepListening {
                    reconnecting = snapshot?.activeTurnID != nil
                    if !reconnecting { attempt = 0 }
                }
            } catch {
                guard valid() else { return }
                syncing = false
                if let serviceError = error as? ServiceError, serviceError != .network,
                   !(keepListening && (serviceError == .unavailable || (serviceError == .invalidResponse && attempt < 3))) {
                    timelineFailure = scope.explain(error, fallback: "暂时无法读取会话。")
                    return
                }
                if keepListening { reconnecting = true }
            }
            guard valid() else { return }
            if attempt >= 3 && keepListening { timelineFailure = "连接已中断，请刷新会话。" }
            if attempt < 3 || keepListening {
                do { try await Task.sleep(for: .seconds(1 << min(attempt, 4))) } catch { return }
            }
            attempt += 1
        }
        if valid() { timelineFailure = "连接已中断，请刷新会话。" }
    }

    private func receive(_ incoming: SessionSnapshot) {
        let state = primaryAgentID == nil ? incoming : incoming.primaryUpdate(previous: snapshot)
        let contains = { (id: String) in state.activeTurnID == id || state.completedTurnIDs.contains(id) }
        if let pending = draft.pending, let id = draft.pendingTurnID, contains(id) {
            admit(pending, turnID: id, messageID: draft.pendingMessageID)
        }
        if !creating {
            if snapshot?.activeTurnID != state.activeTurnID {
                followUpPolicy = nil
            }
            steering.reconcile(state)
            if snapshot != state {
                snapshot = snapshot.map { state.preservingHistory(from: $0) } ?? state
            }
            approval.reconcile(state, sessionID: sessionID)
            if let sessionID, parent?.sides.destination?.store === self {
                parent?.sides.markSeen(sessionID, snapshot: state)
            }
        }
        if let id = acceptedTurnID, contains(id) {
            // A turn ID can arrive before the user message in either kind of chat.
            guard state.hasPublishedPrompt(id, messageID: acceptedMessageID) else { return }
            acceptedMessageID = nil
            acceptedTurnID = nil
            submittedMode = nil
            submittedText = nil
        }
    }
}

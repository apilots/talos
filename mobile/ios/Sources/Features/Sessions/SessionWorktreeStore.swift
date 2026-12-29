import Foundation
import Observation
import TalosModels

@MainActor @Observable
final class SessionWorktreeStore {
    struct FreshRequest: Equatable {
        let checkout: String?
        let expected: SessionWorktree.Recovery
    }

    private(set) var status = SessionWorktree()
    private(set) var working = false
    private(set) var failure: String?
    private(set) var freshRequest: FreshRequest?
    private var revision = 0
    private var decisionID: String?

    var unavailablePath: String? {
        status.unavailable ? status.checkout ?? status.recovery?.path : nil
    }

    private func apply(_ value: SessionWorktree) {
        if status.unavailable && !value.unavailable && decisionID == nil { failure = nil }
        status = value
        if !value.unavailable || value.recovery != freshRequest?.expected { freshRequest = nil }
        if let removal = value.removal, removal.id == decisionID, removal.state == .failed {
            failure = "未能移除工作树。"
        } else if decisionID != nil && value.removal?.id != decisionID {
            decisionID = nil
            failure = nil
        }
    }

    func refresh(scope: SessionScope, sessionID: String) async {
        guard !working, scope.drafts.isCurrent, let service = scope.service as? any SessionGitServing else { return }
        let token = revision
        // Older Computers may not offer Git operations. Keep the conversation usable.
        if let result = try? await service.worktree(sessionID: sessionID, action: .status),
           !Task.isCancelled, scope.drafts.isCurrent, token == revision {
            apply(result)
        }
    }

    func observe(scope: SessionScope, sessionID: String) async {
        guard scope.service is any SessionGitServing else { return }
        while !Task.isCancelled, scope.drafts.isCurrent {
            await refresh(scope: scope, sessionID: sessionID)
            let fast = status.unavailable || status.removal?.state == .approved
            do { try await Task.sleep(for: .seconds(fast ? 5 : 30)) } catch { return }
        }
    }

    func candidates(scope: SessionScope, sessionID: String) async throws -> [String] {
        guard let service = scope.service as? any SessionGitServing, scope.drafts.isCurrent,
              unavailablePath != nil else { throw ServiceError.invalidRequest }
        let source = status
        let list = try await service.worktree(sessionID: sessionID, action: .list)
        guard !Task.isCancelled, scope.drafts.isCurrent, status.unavailable,
              source.checkout == status.checkout, source.recovery == status.recovery else { throw CancellationError() }
        return list.entries.compactMap { path, owner in
            if owner == nil && path != status.checkout { return path }
            if status.recovery != nil && owner == sessionID && path == status.checkout { return path }
            return nil
        }
    }

    func dismissFreshRequest() { freshRequest = nil }

    func change(_ action: SessionWorktreeAction, store: ConversationStore) async {
        let scope = store.scope
        guard !working, !Task.isCancelled, scope.drafts.isCurrent, let sessionID = store.sessionID,
              let service = scope.service as? any SessionGitServing else { return }
        let fallback: String
        switch action {
        case .repair(let path, let expected):
            guard unavailablePath != nil else { return }
            if let expected {
                guard status.recovery == expected, freshRequest == FreshRequest(checkout: path, expected: expected) else { return }
            }
            fallback = "未能恢复工作树。"
        case .respond(let id, _):
            guard status.removal?.id == id, status.removal?.state == .pending else { return }
            decisionID = id
            fallback = "未能移除工作树。"
        default: return
        }
        working = true
        revision += 1
        freshRequest = nil
        failure = nil
        defer { working = false }
        do {
            let result = try await service.worktree(sessionID: sessionID, action: action)
            guard !Task.isCancelled, scope.drafts.isCurrent else { return }
            apply(result)
            if case .repair = action { store.refresh() }
        } catch {
            guard !Task.isCancelled, scope.drafts.isCurrent else { return }
            failure = scope.explain(error, fallback: fallback)
            // A transport failure does not imply that the native context must be reset.
            guard case .repair(let path, nil) = action,
                  error as? ServiceError == .server(code: "conflict"),
                  let expected = status.recovery,
                  let current = try? await service.worktree(sessionID: sessionID, action: .status),
                  !Task.isCancelled, scope.drafts.isCurrent, store.sessionID == sessionID else { return }
            let checkout = status.checkout
            apply(current)
            guard current.unavailable, current.checkout == checkout, current.recovery == expected else { return }
            freshRequest = FreshRequest(checkout: path, expected: expected)
        }
    }
}

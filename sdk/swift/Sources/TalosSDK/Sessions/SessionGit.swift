import TalosModels
import TalosWire

extension SessionGitPlacement {
    var wire: Wire.GitPlacement {
        switch self {
        case .checkoutBranch(let name): return .checkoutBranch(name: name)
        case .createBranch(let name, let base):
            return .createBranch(baseRef: base.map(GatewayField.value) ?? .absent, name: name)
        case .createWorktree(let base):
            return .createWorktree(baseRef: base.map(GatewayField.value) ?? .absent)
        }
    }
}

extension GatewayClient: SessionGitServing {
    public func projectCheckout(projectID: String) async throws -> SessionCheckout? {
        try await checkout(.project(projectId: projectID))
    }

    public func sessionCheckout(sessionID: String) async throws -> SessionCheckout? {
        try await checkout(.session(sessionId: sessionID))
    }

    private func checkout(_ source: Wire.GitCheckoutSource) async throws -> SessionCheckout? {
        let result = try await workspaceCall { try await api.gitCheckoutRead(.init(source: source)) }
        guard let context = result.checkout.value else { return nil }
        return SessionCheckout(root: context.checkoutRoot, currentBranch: context.currentBranch.value,
                               branches: context.branches.map {
            .init(name: $0.name, fullRef: $0.fullRef, local: $0.kind == .local)
        })
    }

    public func worktree(sessionID: String, action: SessionWorktreeAction) async throws -> SessionWorktree {
        let request: Wire.GitWorktreeRequest
        switch action {
        case .status: request = .status(sessionId: sessionID)
        case .list: request = .list(sessionId: sessionID)
        case .repair(let path, let recovery):
            if let recovery {
                request = .recoverWithFreshContext(checkout: path.map(GatewayField.value) ?? .null,
                    expected: .init(path: recovery.path, revision: recovery.revision), sessionId: sessionID)
            } else if let path {
                request = .rebind(checkout: path, sessionId: sessionID)
            } else {
                request = .unbind(sessionId: sessionID)
            }
        case .respond(let id, let remove):
            let response: Wire.ExternalPermissionResponse = remove ? .selectedOption(optionId: "remove") : .cancelled
            request = .respondRemoval(operationId: id, response: .externalPermission(response: response), sessionId: sessionID)
        }
        let result = try await workspaceCall { try await api.gitWorktreeManage(request) }
        let removal = result.removal.value.flatMap { item -> SessionWorktree.Removal? in
            let state: SessionWorktree.Removal.State
            switch item.state {
            case .pendingApproval: state = .pending
            case .approved: state = .approved
            case .failed: state = .failed
            default: return nil
            }
            return .init(id: item.operationId, state: state, checkout: item.checkout, branch: item.branch,
                         head: item.head, mergedInto: item.mergedInto, mergeCommit: item.mergeCommit)
        }
        return SessionWorktree(checkout: result.checkout.value, unavailable: result.unavailable,
            recovery: result.nativeRecovery.value.map { .init(path: $0.path, revision: $0.revision) },
            removal: removal, entries: result.worktrees.map { ($0.checkout, $0.sessionId.value) })
    }
}

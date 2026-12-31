public protocol ApprovalServing: Sendable {
    func resolve(_ action: PendingAction, response: ActionResponse) async throws
}

/// Canonical references in one authorized primary conversation.
public protocol AgentLibraryServing: Sendable {
    func agentFiles(agentID: String, sessionID: String, cursor: String?) async throws -> AttachmentPage
}

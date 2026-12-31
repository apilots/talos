import Foundation
import SessionStorage
import TalosModels
import Testing
@testable import SessionsFeature

extension TeamListFixture: AgentLibraryServing {
    func agentFiles(agentID: String, sessionID: String, cursor: String?) throws -> AttachmentPage {
        guard agentID == "lead", sessionID == "primary", let verified else { throw ServiceError.forbidden }
        let file = SessionAttachment(id: "doc", userID: "user", computerID: verified.title, projectID: nil,
                                     filename: "notes.txt", mimeType: "text/plain", sizeBytes: 3)
        return AttachmentPage(files: [file], nextCursor: cursor == nil || verified.providerKind == "cycle" ? "next" : nil)
    }
}

@MainActor
struct TeamLibraryTests {
    private func library(computer: String = "mac", cycle: Bool = false) -> (TeamLibraryStore, TeamListFixture) {
        let member = AgentMember(id: "lead", nodeID: "mac", userID: "user", name: "Lead", teamID: "team",
                                 isLeader: true, providerKind: "kernel", enabled: true, available: true, system: false,
                                 conversationSessionID: "primary")
        let row = SessionSummary(id: "primary", title: computer, lastActivity: .now, hasActiveTurn: false,
                                 providerKind: cycle ? "cycle" : "kernel")
        let fixture = TeamListFixture(members: [member], verified: row)
        let drafts = SessionDraftStore(userID: "user", computerID: "mac",
                                       root: FileManager.default.temporaryDirectory.appending(path: UUID().uuidString))
        let scope = SessionScope(service: fixture, drafts: drafts, computerName: "Mac", onUnauthorized: {}, onUnavailable: {})
        let team = AgentTeam(id: "team", nodeID: "mac", name: "Studio", isDefault: false)
        return (TeamLibraryStore(context: .init(scope: scope, team: team, members: [member], member: member)), fixture)
    }

    @Test func authorizedFilesAreDeduplicatedAndClearedOnRevocation() async {
        let (store, fixture) = library()
        await store.reload()
        #expect(store.files.map(\.id) == ["doc"])
        await fixture.setError(.forbidden)
        await store.reload()
        #expect(store.failure == "当前账号没有此操作的权限。")
        #expect(store.files.isEmpty)
        await fixture.setError(nil)
        await store.reload()
        #expect(store.failure == nil)
        #expect(store.files.map(\.id) == ["doc"])
    }

    @Test func rejectsForeignComputerAndRepeatedCursorWithoutPartialResults() async {
        for (store, _) in [library(computer: "other"), library(cycle: true)] {
            await store.reload()
            #expect(store.failure != nil)
            #expect(store.files.isEmpty)
        }
    }
}

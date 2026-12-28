import Foundation
import SessionStorage
import TalosModels
import Testing
@testable import SessionsFeature

@MainActor
struct TeamChatTests {
    private let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    private let team = AgentTeam(id: "engineering", nodeID: "mac", name: "Engineering", isDefault: true)

    private func member(_ id: String, teamID: String = "engineering", nodeID: String = "mac",
                        userID: String = "actor") -> AgentMember {
        AgentMember(id: id, nodeID: nodeID, userID: userID, name: id.uppercased(), teamID: teamID,
                    isLeader: id == "lead", providerKind: "codex", enabled: true, available: true, system: false,
                    conversationSessionID: "primary-\(id)")
    }

    private func context(_ service: TeamListFixture, members: [AgentMember] = []) -> TeamChatContext {
        let drafts = SessionDraftStore(userID: "actor", computerID: "mac", root: root)
        let scope = SessionScope(service: service, drafts: drafts, computerName: "Mac", onUnauthorized: {}, onUnavailable: {})
        return TeamChatContext(scope: scope, team: team, members: members, member: member("lead"))
    }

    @Test func reservedSessionReusesAdmissionAcrossReopen() async throws {
        defer { try? FileManager.default.removeItem(at: root) }
        let service = TeamListFixture(members: [member("lead")],
                                      snapshot: .init(messages: [], completedTurnIDs: ["turn"]))
        let chat = context(service)
        let id = "primary-lead"
        let result = try await chat.verify(sessionID: id)
        #expect(result == nil)
        let row = SessionSummary(id: id, title: "Lead", lastActivity: .now, hasActiveTurn: false, providerKind: "codex")
        let first = ConversationStore(scope: chat.scope, session: row, primaryAgentID: "lead")
        first.prepareFirstContact()
        first.setText("Review")
        await service.setError(.network)
        await first.send()
        #expect(first.draft.pending != nil)
        #expect(try chat.scope.drafts.load(nil).text.isEmpty)
        #expect(try chat.scope.drafts.load("primary-peer").text.isEmpty)
        await service.setError(nil)
        let reopened = ConversationStore(scope: chat.scope, session: row, primaryAgentID: "lead")
        reopened.prepareFirstContact()
        await reopened.send()
        await reopened.observe()
        let requests = await service.sendRequests
        try #require(requests.count == 2)
        #expect(requests[0] == requests[1])
        #expect(requests[0].0 == "lead")
        #expect(requests[0].1 == "Review")
        #expect(!requests[0].2.isEmpty)
        #expect(await service.requests.isEmpty)
        #expect(reopened.submittedText == nil)
        #expect(try chat.scope.drafts.load(id).pending == nil)
    }

    @Test func rejectsMovedMembersMissingWorkAndCrossScopePeers() async throws {
        let moved = member("lead", teamID: "another")
        let chat = context(TeamListFixture(members: [moved]), members: [
            member("lead"), member("peer"), member("other", nodeID: "tablet"),
            member("elsewhere", teamID: "another"), member("stranger", userID: "other")
        ])
        #expect(chat.peers.map(\.id) == ["peer"])
        await #expect(throws: ServiceError.invalidResponse) { try await chat.verify(sessionID: "primary-lead") }
        await #expect(throws: ServiceError.invalidResponse) { try await chat.workOwner(sessionID: "work") }
        await #expect(throws: ServiceError.invalidResponse) { try await chat.verify(sessionID: "primary-peer") }
    }

    @Test func contactLinksComeOnlyFromStructuredRequestsAndSurvivePaging() {
        let history = SessionSnapshot(messages: [.init(id: "m", role: .user, text: "Ask ghost", turnID: "a")],
                                      completedTurnIDs: ["a"], agentReceipts: [
            .init(id: "1", turnID: "a", requestID: "", kind: "activity", agentIDs: ["ghost"]),
            .init(id: "2", turnID: "a", requestID: "r", kind: "handoff", agentIDs: ["lead", "peer", "peer"])
        ])
        let tail = SessionSnapshot(messages: [], completedTurnIDs: ["b"], agentReceipts: [
            .init(id: "3", turnID: "b", requestID: "r", kind: "activity", agentIDs: ["peer", "second"]),
            .init(id: "4", turnID: "b", requestID: "x", kind: "reply", agentIDs: ["ghost"])
        ])
        let combined = tail.prepending(history, turns: ["a"])
        let contacts = TeamContact.contacts(combined.agentReceipts, member: "lead")
        #expect(contacts.map(\.peer) == ["peer", "second"])
        #expect(contacts.map(\.receipt.id) == ["2", "3"])
        let items = TeamChatItem.ordered(combined, member: "lead")
        #expect(items.count == 3)
        #expect(items.first?.id == "message:m")
    }

    @Test func forwardingRechecksRecipientsBeforeSharingText() async throws {
        let roster = [member("lead"), member("peer"), member("moved")]
        let service = TeamListFixture(members: [member("lead"), member("peer"), member("moved", teamID: "another")])
        let chat = context(service, members: roster)
        try await chat.checkRecipients([member("peer")])
        await #expect(throws: ServiceError.forbidden) { try await chat.checkRecipients([member("peer"), member("moved")]) }
        await #expect(throws: ServiceError.forbidden) { try await chat.checkRecipients([member("lead")]) }
    }

    @Test func delegatedApprovalResolvesActualOwnerWithinTeam() async throws {
        let row = SessionSummary(id: "work", title: "Check", lastActivity: .now, hasActiveTurn: true, providerKind: "codex")
        let roster = [member("lead"), member("peer"), member("downstream")]
        let service = TeamListFixture(members: roster, verified: row)
        let chat = context(service, members: roster)
        let owner = try await chat.workOwner(sessionID: "work")
        #expect(owner.member.id == "downstream")
        let missing = context(service, members: [member("lead"), member("peer")])
        await #expect(throws: ServiceError.forbidden) { try await missing.workOwner(sessionID: "work") }
    }

    @Test func workUsesOnlyRedactedSnapshotsAndSubmitsOnceToTheBoundAction() async throws {
        let row = SessionSummary(id: "work", title: "Check", lastActivity: .now, hasActiveTurn: true, providerKind: "codex")
        let action = PendingAction(sessionID: "work", turnID: "turn", actionID: "approve", callID: "call",
                                   request: .sandbox(tool: "run", reason: .sandboxBypass,
                                                     scope: .command(command: "check", directory: ".", risk: nil),
                                                     decisions: [.allowOnce, .deny]))
        let service = TeamListFixture(members: [member("lead")], verified: row,
                                      snapshot: .init(messages: [], activeTurnID: "turn",
                                                      waitingForInput: true, pendingAction: action))
        let work = TeamWorkStore(context: context(service), sessionID: row.id)
        await work.update()
        #expect(work.summary == row)
        #expect(work.approval.current == action)
        await work.respond(to: action, with: .decision(.allowOnce))
        await work.update()
        await work.respond(to: action, with: .decision(.allowOnce))
        #expect(await service.resolutions == [action])
        #expect(await service.snapshots.isEmpty)
        #expect(await service.workReads == ["work", "work"])
    }

    @Test func workKeepsAuthorizedSummaryWhenActiveTurnIsUnavailable() async throws {
        let row = SessionSummary(id: "work", title: "Check", lastActivity: .now, hasActiveTurn: false, providerKind: "codex")
        let service = TeamListFixture(members: [member("lead")], verified: row)
        let work = TeamWorkStore(context: context(service), sessionID: row.id, summary: row)
        await service.setError(.network)
        await work.update()
        #expect(work.summary == row)
        #expect(work.failure != nil)
        #expect(work.running == nil)
        #expect(await service.snapshots.isEmpty)
        await service.setError(nil)
        await work.update()
        #expect(work.running == false)
        #expect(work.failure == nil)
    }

    @Test func exchangeUsesSenderIdentityAndGroupsOnlyVisibleMessages() {
        let messages = [("peer", "lead"), ("other", "lead"), ("peer", "lead"), ("lead", "peer"), ("peer", "lead")]
            .map { AgentExchangeMessage(sender: $0.0, recipient: $0.1, text: $0.0) }
        let lines = ExchangeLine.transcript(messages, source: "lead", peer: "peer")
        #expect(lines.map(\.fromPeer) == [true, true, false, true])
        #expect(lines.map(\.startsGroup) == [true, false, true, true])
        #expect(lines.map(\.text) == ["peer", "peer", "lead", "peer"])
        #expect(lines.map(\.id) == [0, 1, 2, 3])
        #expect(ExchangeLine.transcript(messages, source: "lead", peer: "lead").isEmpty)
    }

    @Test func exchangesAreRestrictedToTheSelectedPair() {
        let thread = [("lead", "peer"), ("other", "peer"), ("peer", "lead"), ("lead", "another")]
            .map { AgentExchangeMessage(sender: $0.0, recipient: $0.1, text: "hello") }
            .filter { $0.connects("lead", with: "peer") }
        #expect(thread.map(\.sender) == ["lead", "peer"])
    }
}

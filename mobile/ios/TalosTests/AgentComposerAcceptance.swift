#if targetEnvironment(simulator)
import SwiftUI
@testable import ExecutionFeature
@testable import SessionStorage
@testable import SessionsFeature
import TalosModels
import TalosSDK
import XCTest

extension LiveConnectionsTests {
    /// Runs against the dedicated QA team only, before any other member messages.
    func verifyAgentComposer(gateway: GatewayClient, scope: SessionScope, run: String) async throws {
        let lead = try await gateway.agentMember(agentID: "milo")
        let teams = try await gateway.agentTeams()
        let team = try XCTUnwrap(teams.first { $0.id == lead.teamID })
        let roster = try await gateway.agentMembers(teamID: team.id)
        let context = TeamChatContext(scope: scope, team: team, members: roster, member: lead)
        let recipients = context.peers.filter { ["nova", "echo"].contains($0.id) }
        let session = try XCTUnwrap(lead.conversationSessionID)
        guard lead.isLeader, recipients.count == 2 else { throw ServiceError.invalidRequest }
        let first = try await gateway.sendAgent(agentID: lead.id, text: "请只回复「已准备好」，不调用任何工具。",
                                                requestID: UUID().uuidString.lowercased())
        guard first.sessionID == session else { throw ServiceError.invalidResponse }
        let baseline = try await gateway.snapshot(sessionID: session)
        if baseline.activeTurnID == first.turn.turnID, let cursor = baseline.lastEventID {
            for try await update in gateway.updates(sessionID: session, after: cursor) {
                if update.completedTurnIDs.contains(first.turn.turnID) {
                    print("PASS A03 resumed active Primary stream from server cursor")
                    break
                }
                if update.activeTurnID == nil { break }
            }
        } else {
            print("PARTIAL A03 no active cursor at first read")
        }
        _ = try await completedAgentTurn(gateway, admission: first)
        let verified = try await context.verify(sessionID: session)
        let row = try XCTUnwrap(verified)
        let chat = ConversationStore(scope: scope, session: row, primaryAgentID: lead.id)
        await chat.observe()
        var prefs = try await gateway.agentPreferences(sessionID: session, provider: lead.providerKind, agentID: lead.id)
        XCTAssertEqual(prefs.boundAgentID, lead.id)
        do {
            _ = try await gateway.agentPreferences(sessionID: session, provider: lead.providerKind,
                                                   agentID: recipients[0].id)
            XCTFail("A different member must not read this Primary as their own")
        } catch ServiceError.forbidden {}
        if let effort = prefs.selected.efforts.first(where: { $0 != prefs.effort }) {
            let updated = try await gateway.updateSessionPreferences(.model(id: prefs.selected.id, effort: effort),
                                                                      expected: prefs, confirmedAccess: false)
            prefs = try await gateway.agentPreferences(sessionID: session, provider: lead.providerKind, agentID: lead.id)
            XCTAssertEqual(updated, prefs)
            XCTAssertEqual(prefs.effort, effort)
            let unchanged = try await gateway.agentMember(agentID: lead.id)
            XCTAssertEqual(unchanged.modelID, lead.modelID)
            XCTAssertEqual(unchanged.effort, lead.effort)
            XCTAssertEqual(prefs.provider, lead.providerKind)
            print("PASS A03 Primary model patch, effort readback and unchanged Agent defaults")
        } else {
            print("PARTIAL A03 no alternate explicit reasoning effort")
        }
        try await render("team-model", run: run) {
            NavigationStack { TeamChatView(context: context) }
                .sheet(isPresented: .constant(true)) {
                    SessionPreferencesView(scope: scope, sessionID: session, provider: lead.providerKind, agentID: lead.id)
                }
        }
        chat.updateAttachmentKinds(prefs.selected.attachmentKinds)
        let symbol = try XCTUnwrap(UIImage(systemName: "sun.max.fill",
            withConfiguration: UIImage.SymbolConfiguration(pointSize: 128)))
        let png = UIGraphicsImageRenderer(size: CGSize(width: 180, height: 180)).pngData { renderer in
            UIColor.white.setFill()
            renderer.fill(CGRect(x: 0, y: 0, width: 180, height: 180))
            symbol.withTintColor(.systemOrange, renderingMode: .alwaysOriginal)
                .draw(in: CGRect(x: 22, y: 22, width: 136, height: 136))
        }
        let file = try await gateway.uploadAttachment(filename: "welcome.png", data: png, projectID: nil)
        if prefs.selected.supports(file) {
            chat.attach(file)
            XCTAssertTrue(chat.canSend)
            chat.setText("请用一句话描述欢迎页的图标，无需调用工具。")
            chat.flush()
            try await render("team-composer", run: run) { NavigationStack { TeamChatView(context: context) } }
            try await sendMemberDraft(chat)
            let reader = MessageFiles(scope: scope, projectID: nil)
            guard let message = chat.snapshot?.messages.first(where: {
                $0.role == .user && $0.parts.contains(.fileReference(file.id))
            }), let target = FilePreviewTarget.references(in: message).first(where: { $0.id == file.id }),
                try await reader.metadata(target) == file,
                case .image(let bytes) = try await reader.image(file),
                UIImage(data: bytes) != nil else { throw ServiceError.invalidResponse }
            try await render("team-media", run: run) {
                MessageGallery(photos: [file], reader: reader, initial: target.id)
            }
            print("PASS A03 member image, restored file ID and image preview")
        } else {
            try await render("team-composer", run: run) { NavigationStack { TeamChatView(context: context) } }
            print("PARTIAL A03 selected model does not accept image input")
        }
        try await context.checkRecipients(recipients)
        let previous = Set((chat.snapshot?.agentReceipts ?? []).map(\.requestID))
        let note = "请分别联系这两位成员，请他们各写一句登录页欢迎语，等两人都答复后向我汇总。"
        chat.setText(context.forwardingMessage(to: recipients, note: note, locale: Locale(identifier: "zh-Hans")))
        try await sendMemberDraft(chat)
        var confirmed = Set<String>()
        let deadline = ContinuousClock.now.advanced(by: .seconds(90))
        repeat {
            let snapshot = try await gateway.snapshot(sessionID: session)
            let contacts = TeamContact.contacts(snapshot.agentReceipts, member: lead.id)
            for contact in contacts where !previous.contains(contact.receipt.requestID) &&
                recipients.contains(where: { $0.id == contact.peer }) && !confirmed.contains(contact.peer) {
                let thread = try await gateway.agentExchange(sessionID: session, requestID: contact.receipt.requestID)
                let lines = ExchangeLine.transcript(thread, source: lead.id, peer: contact.peer)
                if lines.contains(where: { !$0.fromPeer }) && lines.contains(where: \.fromPeer) {
                    confirmed.insert(contact.peer)
                }
            }
            if confirmed.count == 2 && snapshot.activeTurnID == nil { break }
            try await Task.sleep(for: .seconds(2))
        } while ContinuousClock.now < deadline
        await chat.observe()
        try await render("team-receipts", run: run) {
            NavigationStack {
                TeamChatActivity(context: context, store: chat, delegations: .constant([]),
                                 failure: .constant(nil), established: true)
            }
        }
        guard confirmed == Set(recipients.map(\.id)) else { throw ServiceError.invalidResponse }
        print("PASS A05 two distinct recipients with bidirectional exchanges")
        let direct = context.selecting(recipients[0])
        let personal = try await gateway.sendAgent(agentID: direct.member.id, text: "请只回复「收到」，无需调用工具。",
                                                   requestID: UUID().uuidString.lowercased())
        guard personal.sessionID == direct.member.conversationSessionID, personal.sessionID != session else {
            throw ServiceError.invalidResponse
        }
        _ = try await completedAgentTurn(gateway, admission: personal)
        _ = try await direct.verify(sessionID: personal.sessionID)
        try await render("team-direct", run: run) { NavigationStack { TeamChatView(context: direct) } }
        print("PASS A05 direct message and reply on the selected peer's Primary")
    }

    /// Independent first-contact probe on the disposable QA Computer populated by seedTeams.
    func verifyFirstAgentImage(gateway: GatewayClient, scope: SessionScope, run: String) async throws {
        let teams = try await gateway.agentTeams()
        let team = try XCTUnwrap(teams.first { $0.id == "team-studio" })
        let roster = try await gateway.agentMembers(teamID: team.id)
        let member = try XCTUnwrap(roster.first { $0.id == "milo" })
        let context = TeamChatContext(scope: scope, team: team, members: roster, member: member)
        let id = try XCTUnwrap(member.conversationSessionID)
        guard try await context.verify(sessionID: id) == nil else { throw ServiceError.invalidRequest }
        let prefs = try await gateway.agentPreferences(sessionID: id, provider: member.providerKind, agentID: member.id)
        guard prefs.boundAgentID == member.id, prefs.selected.id == member.modelID,
              prefs.selected.attachmentKinds.contains("image") else { throw ServiceError.invalidResponse }
        let reserved = SessionSummary(id: id, title: member.name, lastActivity: .now,
                                      hasActiveTurn: false, providerKind: member.providerKind)
        let store = ConversationStore(scope: scope, session: reserved, primaryAgentID: member.id)
        store.prepareFirstContact()
        store.updateAttachmentKinds(prefs.selected.attachmentKinds)
        let png = UIGraphicsImageRenderer(size: CGSize(width: 144, height: 144)).pngData { renderer in
            UIColor.systemBlue.setFill()
            renderer.fill(CGRect(x: 0, y: 0, width: 144, height: 144))
            UIColor.white.setFill()
            renderer.cgContext.fillEllipse(in: CGRect(x: 32, y: 32, width: 80, height: 80))
        }
        let file = try await gateway.uploadAttachment(filename: "start.png", data: png, projectID: nil)
        store.attach(file)
        guard store.canSend, store.draft.text.isEmpty else { throw ServiceError.invalidRequest }
        store.setText("请用一句话描述这个图标，无需使用工具。")
        store.flush()
        try await render("team-first-image", run: run) { NavigationStack { TeamChatView(context: context) } }
        try await sendMemberDraft(store)
        guard try await context.verify(sessionID: id) != nil else { throw ServiceError.invalidResponse }
        let actual = try await gateway.agentPreferences(sessionID: id, provider: member.providerKind, agentID: member.id)
        let snapshot = try await gateway.snapshot(sessionID: id)
        guard actual.selected.id == prefs.selected.id, actual.boundAgentID == member.id,
              let turn = snapshot.completedTurnIDs.first,
              snapshot.messages.contains(where: {
                  $0.role == .user && $0.turnID == turn && $0.parts.contains(.fileReference(file.id))
              }), snapshot.messages.contains(where: {
                  $0.role == .assistant && $0.turnID == turn && !$0.text.isEmpty
              }) else { throw ServiceError.invalidResponse }
        try await render("team-first-reply", run: run) { NavigationStack { TeamChatView(context: context) } }
        print("PASS A03 first contact with image, Primary binding, inherited model and reply")
    }

    private func sendMemberDraft(_ store: ConversationStore) async throws {
        let before = store.snapshot?.completedTurnIDs ?? []
        guard store.canSend else { throw ServiceError.invalidRequest }
        await store.send()
        await store.observe()
        guard store.actionFailure == nil, store.timelineFailure == nil, store.draft.pending == nil,
              let after = store.snapshot, after.completedTurnIDs.contains(where: { !before.contains($0) }) else {
            throw ServiceError.invalidResponse
        }
    }

    private func completedAgentTurn(_ gateway: GatewayClient, admission: AgentAdmission) async throws -> SessionSnapshot {
        let deadline = ContinuousClock.now.advanced(by: .seconds(65))
        repeat {
            let snapshot = try await gateway.snapshot(sessionID: admission.sessionID)
            if snapshot.completedTurnIDs.contains(admission.turn.turnID),
               snapshot.messages.contains(where: {
                   $0.turnID == admission.turn.turnID && $0.role == .assistant && !$0.text.isEmpty
               }) { return snapshot }
            try await Task.sleep(for: .seconds(1))
        } while ContinuousClock.now < deadline
        throw ServiceError.invalidResponse
    }
}
#endif

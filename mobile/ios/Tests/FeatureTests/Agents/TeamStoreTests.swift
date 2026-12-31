import Foundation
import TalosModels
import Testing
@testable import AgentsFeature

@MainActor
struct TeamStoreTests {
    let team = AgentTeam(id: "ops", nodeID: "node", name: "Operations", isDefault: true)
    let leader = AgentMember(id: "owner", nodeID: "node", userID: "user", name: "Nova", teamID: "ops",
                             isLeader: true, providerKind: "kernel", enabled: true, available: true, system: false,
                             conversationSessionID: "primary", description: "监控", definitionRevision: 7, metadataRevision: 4)
    let model = SessionModel(provider: "sample", modelID: "fast", name: "Fast", efforts: ["high", "low"],
                             defaultEffort: "low")

    private func store(_ service: TeamListFixture) -> TeamStore {
        let value = TeamStore(service: service, sessions: service, computerName: "Host", isCurrent: { true },
                              explain: { _, fallback in fallback })
        value.setReady(true)
        return value
    }

    @Test func directoryFiltersForeignRowsAndVerifiesBoundSessionBeforeShowingPublicReply() async {
        let foreign = AgentMember(id: "other", nodeID: "different", userID: "user", name: "Other", teamID: "ops",
                                  isLeader: false, providerKind: "kernel", enabled: true, available: true, system: false,
                                  conversationSessionID: "private")
        let service = TeamListFixture(teams: [team], members: [leader, foreign],
                                      verified: .init(id: "primary", title: "Main", lastActivity: Date(),
                                                      hasActiveTurn: true, providerKind: "kernel"),
                                      snapshot: .init(messages: [
                                        .init(id: "1", role: .assistant, text: "Older reply"),
                                        .init(id: "2", role: .assistant, text: "Latest reply"),
                                        .init(id: "3", role: .user, text: "Private request"),
                                        .init(id: "4", role: .system, text: "System data")
                                      ], waitingForInput: true))
        let store = store(service)
        await store.load()
        #expect(store.roster(team) == [leader])
        #expect(store.matches(team, query: "nOV") == [leader])
        #expect(store.matches(team, query: "监控") == [leader])
        #expect(store.matches(team, query: "Other").isEmpty)
        #expect(store.previews[leader.id]?.reply == "Latest reply")
        #expect(store.previews[leader.id]?.pending == true)
        #expect(await service.snapshots == ["primary"])
        await service.setError(.network)
        await store.refreshPreviews(detail: nil, includeIdle: false)
        #expect(store.previews[leader.id]?.pending == true)
        await service.setError(nil)
        await service.setSnapshot(.init(messages: []))
        await store.refreshPreviews(detail: nil, includeIdle: false)
        #expect(store.previews[leader.id]?.activity == .idle)
        await service.setSnapshot(.init(messages: [], waitingForInput: true))
        await store.refreshPreviews(detail: nil, includeIdle: false)
        #expect(await service.snapshots == ["primary", "primary"])
        await store.refreshPreviews(detail: nil, includeIdle: true)
        #expect(store.previews[leader.id]?.pending == true)
        await service.setError(.forbidden)
        await store.load()
        #expect(store.failure != nil && !store.canEdit)
        #expect(store.teams.isEmpty && store.previews.isEmpty)
        await service.setError(nil)
        await store.load(detail: team)
        #expect(store.canEdit && store.roster(team) == [leader])
    }

    @Test func detailOwnsRefreshAndSkipsDisabledAndUnchangedIdleHistory() async {
        func inactive(_ id: String, enabled: Bool) -> AgentMember {
            AgentMember(id: id, nodeID: "node", userID: "user", name: id, teamID: team.id,
                        isLeader: false, providerKind: "kernel", enabled: enabled, available: !enabled,
                        system: false, conversationSessionID: "primary")
        }
        let service = TeamListFixture(teams: [team], members: [
            leader, inactive("disabled", enabled: false), inactive("offline", enabled: true)
        ], verified: .init(id: "primary", title: "Main", lastActivity: Date(),
                           hasActiveTurn: false, providerKind: "kernel"),
           snapshot: .init(messages: [.init(id: "1", role: .assistant, text: "Done")]))
        let store = store(service)
        await store.load(detail: team)
        #expect(!store.canPoll(detail: nil))
        #expect(store.canPoll(detail: team))
        await store.refreshPreviews(detail: nil, includeIdle: true)
        await store.refreshPreviews(detail: team, includeIdle: true)
        #expect(store.previews[leader.id]?.reply == "Done")
        #expect(await service.snapshots == ["primary"])
        store.setReady(false)
        #expect(!store.canPoll(detail: team))
    }

    @Test func expiredLoginDuringPreviewClearsPreviouslyLoadedDirectory() async {
        let directory = TeamListFixture(teams: [team], members: [leader],
                                        verified: .init(id: "primary", title: "Main", lastActivity: Date(),
                                                        hasActiveTurn: true, providerKind: "kernel"))
        let sessions = TeamListFixture()
        await sessions.setError(.unauthorized)
        var failure: ServiceError?
        let store = TeamStore(service: directory, sessions: sessions, computerName: "Host", isCurrent: { true },
                              explain: { failure = $0 as? ServiceError; return $1 })
        store.setReady(true)
        await store.load()
        #expect(failure == .unauthorized)
        #expect(store.teams.isEmpty && store.members.isEmpty && !store.canEdit)
    }

    @Test func unverifiedConversationNeverLoadsHistory() async {
        let service = TeamListFixture(teams: [team], members: [leader])
        let store = store(service)
        await store.load(detail: team)
        #expect(await service.snapshots.isEmpty)
        #expect(store.previews.isEmpty)
        #expect(store.roster(team) == [leader])
    }

    @Test func interruptionInvalidatesWriteAndRequiresReconciliation() async {
        let store = store(TeamListFixture(teams: [team]))
        await store.load()
        let result = await store.save {
            store.setReady(false)
            store.setReady(true)
            return team
        }
        #expect(result == nil && store.editFailure != nil)
        store.beginEditing()
        #expect(store.editFailure == nil)
    }

    @Test func providerSwitchPreservesNameAndIdentityAndRejectsStaleCatalog() {
        var draft = TeamMemberDraft(nil)
        #expect(!draft.valid)
        draft.value.name = "Nova"
        let id = draft.value.agentID
        #expect(draft.valid && draft.value.providerKind == "kernel" && draft.value.modelID == nil)
        let catalog = SessionCatalog(choices: [.init(model: model, toggle: false, reset: .required)],
                                     permissionModes: [], defaultMode: nil)
        draft.apply(catalog, provider: "kernel")
        draft.selectModel(model.id)
        #expect(draft.value.effort == "low" && draft.valid)
        draft.value.effort = nil
        #expect(!draft.valid)
        draft.value.effort = "high"
        draft.selectProvider("codex")
        draft.apply(catalog, provider: "kernel")
        #expect(draft.choices.isEmpty && draft.value.modelID == nil && draft.value.effort == nil)
        #expect(draft.value.name == "Nova" && draft.value.agentID == id && draft.valid)
    }

    @Test func memberNameUsesTheSameUnicodeScalarLimitAsTheComputer() {
        var draft = TeamMemberDraft(nil)
        draft.value.name = String(repeating: "👋🏽", count: 128)
        #expect(draft.valid)
        draft.value.name += "a"
        #expect(!draft.valid)
        draft.value.name = "   "
        #expect(!draft.valid)
    }

    @Test func avatarPreviewRequiresMatchingAccountAndComputer() async {
        let store = store(TeamListFixture())
        func member(_ fileID: String) -> AgentMember {
            AgentMember(id: "owner", nodeID: "node", userID: "user", name: "Nova", teamID: "ops",
                        isLeader: true, providerKind: "kernel", enabled: true, available: true, system: false,
                        avatar: .image(fileID: fileID))
        }
        #expect(await store.avatarImage(for: member("photo")) == Data([1]))
        #expect(await store.avatarImage(for: member("other-user")) == nil)
        #expect(await store.avatarImage(for: member("other-node")) == nil)
        store.setReady(false)
        #expect(await store.avatarImage(for: member("photo")) == nil)
    }

    @Test func memberEditingLocksProviderAndRetainsServerRevisions() {
        var draft = TeamMemberDraft(leader)
        draft.selectProvider("codex")
        draft.value.name = "Team lead"
        #expect(draft.value.providerKind == "kernel")
        #expect(draft.value.agentID == leader.id)
        #expect(draft.original?.definitionRevision == 7 && draft.original?.metadataRevision == 4)
    }

    @Test func avatarPreservesMetadataAndPreviewIsIndependentOfSavedAppearance() {
        var choice = AvatarSelection(.preset(shape: "cloud", color: "blue", material: "jelly"))
        #expect(choice.featuredName == nil)
        choice.applyFeatured("octo")
        #expect(choice.value == .preset(shape: "octo", color: "orange", material: "plush"))
        choice.tab = .character
        choice.character = "redPanda"
        #expect(choice.value == .preset(shape: "redPanda", color: "ink"))
        choice.tab = .shape
        #expect(choice.featuredName == "octo")
        let original = AgentAvatar.preset(shape: "talosCat", color: "mint", material: "sticker")
        #expect(AvatarSelection(original).value == original)
        #expect(AvatarSelection(.image(fileID: "file")).value == .image(fileID: "file"))
        #expect(AvatarSelection.filename(Data("not an image".utf8)) == nil)
        #expect(AvatarSelection.filename(Data(count: 2 * 1024 * 1024 + 1)) == nil)
    }

    @Test func avatarTapsRespectActivityAndKeepItsClock() throws {
        let motion = AvatarMotion.shared
        let start = Date(timeIntervalSinceReferenceDate: 0)
        func time(_ seconds: Double) -> Date { start.addingTimeInterval(seconds) }
        var idle = AvatarPlayback(track: "idle", at: start)
        func checkTap(_ seconds: Double, doubleTap: Bool = false, choices: [String]) throws {
            let before = idle.frame(at: time(seconds))
            idle.tap(at: time(seconds), doubleTap: doubleTap)
            #expect(idle.frame(at: time(seconds)) == before)
            let peak = try #require(idle.frame(at: time(seconds + 0.25)))
            #expect(choices.contains { motion.frame(track: "gesture-" + $0, elapsed: 0.25) == peak })
        }
        try checkTap(0, choices: ["wink", "nod", "laugh"])
        try checkTap(0.64, choices: ["startle", "shake", "hop"])
        try checkTap(1.30, choices: ["wink", "nod", "laugh"])
        try checkTap(2, doubleTap: true, choices: ["startle", "shake", "hop"])
        let tapped = idle.frame(at: time(2.25))
        idle.change(to: "completed", at: time(2.25))
        #expect(idle.frame(at: time(2.25)) == tapped)
        #expect(idle.frame(at: time(2.75)) == motion.frame(track: "completed", elapsed: 0.5))

        for state in TeamActivity.allCases where state != .idle {
            let track = state.rawValue
            var playback = AvatarPlayback(track: track, at: start)
            playback.tap(at: time(2))
            let still = [.paused, .offline, .completed].contains(state)
            let expected = try #require(motion.frame(track: still ? track : "reaction-" + track,
                                                     elapsed: still ? 2.25 : 0.25))
            #expect(playback.frame(at: time(2.25)) == expected)
            #expect(playback.frame(at: time(4)) == motion.frame(track: track, elapsed: 4))
        }
    }

    @Test func bundledArtworkCoversEveryChoiceAndLoopsOnlyTheSteadyPart() async throws {
        let motion = AvatarMotion.shared
        #expect(motion.states == TeamActivity.allCases.map(\.rawValue))
        #expect(motion.characters.count == 10 && motion.shapes.count == 20)
        #expect(motion.colors.count == 12 && motion.materials.count == 5)
        #expect(motion.ink.count == motion.colors.count * motion.materials.count)
        #expect(motion.palette.count == motion.colors.count && motion.featured.count == 5)
        for name in motion.states + motion.gestures.map({ "gesture-" + $0 }) + motion.faces.map({ "face-" + $0 }) {
            let frames = try #require(motion.tracks[name])
            #expect(frames.allSatisfy { $0.count == 21 && (0..<12).contains(Int($0[5])) })
            #expect(motion.frame(track: name, elapsed: 0) == frames.first)
        }
        let frames = try #require(motion.tracks["completed"])
        #expect(motion.frame(track: "completed", elapsed: Double(frames.count) / 15) == frames[frames.count - 90])
        let art = AvatarArtwork()
        for name in motion.characters + motion.shapes {
            let sprite = AvatarSprite(shape: name, color: "slate", material: "matrix", pixels: 54)
            let tiles = try #require(await art.tiles(for: sprite))
            #expect(tiles.images.count == (motion.characters.contains(name) ? 12 : 1))
            #expect(tiles.images.first?.width == 54)
            #expect(await art.tiles(for: sprite) === tiles)
        }
    }
}

extension TeamListFixture: AttachmentPreviewServing {
    func uploadAttachment(filename: String, data: Data, projectID: String?,
                          progress: (@Sendable (Int64, Int64) -> Void)?) throws -> SessionAttachment {
        throw ServiceError.invalidRequest
    }

    func attachments(projectID: String?, cursor: String?) throws -> AttachmentPage { throw ServiceError.invalidRequest }

    func attachment(fileID: String, projectID: String?) -> SessionAttachment {
        .init(id: fileID, userID: fileID == "other-user" ? "other" : "user",
              computerID: fileID == "other-node" ? "other" : "node", projectID: nil,
              filename: "avatar.png", mimeType: "image/png", sizeBytes: 1)
    }

    func preview(_ file: SessionAttachment, projectID: String?) -> AttachmentPreview { .image(Data([1])) }
}

import ExecutionFeature
import Foundation
import SessionStorage
import TalosModels
import Testing
@testable import SessionsFeature

@MainActor
struct MessageFilesTests {
    @Test func captionKeepsNonFilePartsAndInvalidReferences() {
        let message = SessionMessage(id: "m", role: .user, parts: [
            .fileReference("one"), .text("Compare"), .fileReference("two"), .audio,
            .fileReference("one"), .fileReference("../invalid"), .file, .video
        ], turnID: "turn", mode: .goal)
        let targets = FilePreviewTarget.references(in: message)
        #expect(targets.map(\.id) == ["one", "two"])
        let caption = MessageFiles.caption(message, excluding: targets)
        #expect(caption.parts == [.text("Compare"), .audio, .fileReference("../invalid"), .file, .video])
        #expect(caption.mode == .goal)
    }

    @Test func onlyCurrentOwnerCanReadImages() async throws {
        let root = URL.temporaryDirectory.appending(path: UUID().uuidString)
        let drafts = SessionDraftStore(userID: "user", computerID: "node", root: root)
        let scope = SessionScope(service: TeamListFixture(), drafts: drafts, computerName: "node",
                                 onUnauthorized: {}, onUnavailable: {})
        let reader = MessageFiles(scope: scope, projectID: nil)
        let photo = try await reader.metadata(.init(id: "photo"))
        #expect(try await reader.image(photo) == .image(Data([1])))
        for id in ["other-node", "other-user"] {
            await #expect(throws: ServiceError.forbidden) { try await reader.metadata(.init(id: id)) }
        }
        let privateFile = SessionAttachment(id: photo.id, userID: "user", computerID: "node", projectID: "other",
                                            filename: photo.filename, mimeType: photo.mimeType, sizeBytes: 1)
        await #expect(throws: ServiceError.forbidden) { try await reader.image(privateFile) }
        try SessionDraftStore.removeAll(userID: "user", root: root)
        await #expect(throws: ServiceError.forbidden) { try await reader.image(photo) }
    }
}

import CryptoKit
import TalosModels
import Foundation

package struct SessionDraft: Equatable, Codable {
    package let version: Int
    package var text = ""
    package var provider = "kernel"
    package var model: SessionModel?
    package var effort: String?
    package var permissionMode: SessionPermissionMode?
    // Optional storage keeps drafts saved before attachment support readable.
    private var files: [SessionAttachment]?
    package var attachments: [SessionAttachment] {
        get { files ?? [] }
        set { files = newValue.isEmpty ? nil : newValue }
    }
    package var mode: AutomationMode?
    package var gitPlacement: SessionGitPlacement?
    package var pending: TurnSubmission?
    package var pendingTurnID: String?
    package var pendingMessageID: String?
    package var failed: Bool?

    package init() { version = 1 }

    package mutating func edit() {
        pending = nil
        pendingTurnID = nil
        pendingMessageID = nil
        failed = nil
    }
}

/// One Computer on the production service. Account invalidation also fences late network callbacks.
@MainActor
public final class SessionDraftStore {
    private static var epochs: [URL: UUID] = [:]
    private let account: URL
    private let computer: URL
    private let projectID: String?
    private struct SideRoot {
        let id: String
        let generation: UInt64?
    }
    private let sideRoot: SideRoot?
    private var directory: URL {
        guard let projectID else { return computer }
        return computer.appending(path: "projects", directoryHint: .isDirectory)
            .appending(path: Self.key(projectID), directoryHint: .isDirectory)
    }
    private let epoch: UUID

    private static var base: URL {
        URL.applicationSupportDirectory.appending(path: "Talos/Connections/Drafts", directoryHint: .isDirectory)
    }

    public convenience init(userID: String, computerID: String) {
        self.init(userID: userID, computerID: computerID, projectID: nil)
    }

    package init(userID: String, computerID: String, projectID: String? = nil, root: URL? = nil) {
        let account = (root ?? Self.base).appending(path: Self.key(userID), directoryHint: .isDirectory)
        let epoch = Self.epochs[account] ?? UUID()
        Self.epochs[account] = epoch
        self.account = account
        self.epoch = epoch
        self.projectID = projectID
        self.sideRoot = nil
        self.computer = account.appending(path: Self.key(computerID), directoryHint: .isDirectory)
    }

    private init(source: SessionDraftStore, projectID: String?, sideRoot: SideRoot? = nil) {
        self.sideRoot = sideRoot
        // Keep the original epoch even if logout raced with navigation.
        account = source.account
        computer = source.computer
        epoch = source.epoch
        self.projectID = projectID
    }

    package func scoped(projectID: String?) -> SessionDraftStore {
        self.projectID == projectID ? self : SessionDraftStore(source: self, projectID: projectID)
    }

    package func sideDrafts(rootID: String, generation: UInt64?) -> SessionDraftStore {
        SessionDraftStore(source: self, projectID: projectID,
                          sideRoot: SideRoot(id: rootID, generation: generation))
    }

    package var isCurrent: Bool { Self.epochs[account] == epoch }

    public static func removeAll(userID: String) throws {
        try removeAll(userID: userID, root: base)
    }

    package static func removeAll(userID: String, root: URL) throws {
        let account = root.appending(path: key(userID), directoryHint: .isDirectory)
        epochs[account] = nil
        do {
            try FileManager.default.removeItem(at: account)
        } catch CocoaError.fileNoSuchFile {
            return
        }
    }

    package func owns(_ file: SessionAttachment) -> Bool {
        isCurrent && !file.id.isEmpty && file.matches(projectID: projectID) &&
            Self.key(file.userID) == account.lastPathComponent &&
            Self.key(file.computerID) == computer.lastPathComponent
    }

    package func load(_ sessionID: String?) throws -> SessionDraft {
        guard isCurrent else { throw CancellationError() }
        do {
            let draft = try JSONDecoder().decode(SessionDraft.self, from: Data(contentsOf: file(sessionID)))
            guard draft.version == 1, sideRoot != nil || sessionID == nil || draft.permissionMode == nil,
                  sideRoot == nil || (draft.mode == nil && draft.gitPlacement == nil),
                  draft.gitPlacement == nil || (projectID != nil && sessionID == nil),
                  draft.attachments.allSatisfy(owns) else {
                throw CocoaError(.fileReadCorruptFile)
            }
            if let request = draft.pending {
                let validOwner = (sessionID ?? sideRoot?.id).map { $0 == request.sessionID && request.providerKind == nil }
                    ?? (request.providerKind == draft.provider)
                guard validOwner, request.projectID == projectID, !request.requestID.isEmpty, !request.sessionID.isEmpty,
                      draft.mode == nil || request.activation?.mode == draft.mode,
                      request.model == draft.model, request.effort == draft.effort,
                      request.permissionMode == draft.permissionMode,
                      request.gitPlacement == draft.gitPlacement,
                      request.attachments == draft.attachments,
                      request.text == draft.text.trimmingCharacters(in: .whitespacesAndNewlines) else {
                    throw CocoaError(.fileReadCorruptFile)
                }
            }
            return draft
        } catch CocoaError.fileReadNoSuchFile {
            return SessionDraft()
        }
    }

    package func save(_ draft: SessionDraft, for sessionID: String?) throws {
        guard isCurrent else { throw CancellationError() }
        guard draft.attachments.allSatisfy(owns) else { throw ServiceError.forbidden }
        if draft == SessionDraft() {
            do {
                try FileManager.default.removeItem(at: file(sessionID))
            } catch CocoaError.fileNoSuchFile {
                return
            }
            return
        }
        try FileManager.default.createDirectory(at: file(sessionID).deletingLastPathComponent(), withIntermediateDirectories: true)
        var privateDirectory = account
        var attributes = URLResourceValues()
        attributes.isExcludedFromBackup = true
        try privateDirectory.setResourceValues(attributes)
        let bytes = try JSONEncoder().encode(draft)
        #if os(iOS)
        try bytes.write(to: file(sessionID), options: [.atomic, .completeFileProtection])
        #else
        try bytes.write(to: file(sessionID), options: .atomic)
        #endif
    }

    @discardableResult
    package func clear(_ sessionID: String?, matching requestID: String) throws -> Bool {
        guard try load(sessionID).pending?.requestID == requestID else { return false }
        try save(SessionDraft(), for: sessionID)
        return true
    }

    package func removeSession(_ id: String) throws {
        guard sideRoot == nil else { throw ServiceError.invalidRequest }
        try save(SessionDraft(), for: id)
        do {
            try FileManager.default.removeItem(at: sideDirectory(id))
        } catch CocoaError.fileNoSuchFile {
            return
        }
    }

    private func sideDirectory(_ id: String) -> URL {
        directory.appending(path: "sides/" + Self.key(id), directoryHint: .isDirectory)
    }

    private func file(_ sessionID: String?) -> URL {
        let folder = sideRoot.map {
            sideDirectory($0.id).appending(path: $0.generation.map(String.init) ?? "initial", directoryHint: .isDirectory)
        } ?? directory
        return folder.appending(path: (sessionID.map(Self.key) ?? "new") + ".json")
    }

    private static func key(_ value: String) -> String {
        SHA256.hash(data: Data(value.utf8)).map { String(format: "%02x", $0) }.joined()
    }
}

import Foundation

/// A Computer-scoped capability. Only server-issued file IDs can be sent to a Turn.
public protocol AttachmentServing: Sendable {
    func uploadAttachment(filename: String, data: Data, projectID: String?,
                          progress: (@Sendable (Int64, Int64) -> Void)?) async throws -> SessionAttachment
    func attachments(projectID: String?, cursor: String?) async throws -> AttachmentPage
    func attachment(fileID: String, projectID: String?) async throws -> SessionAttachment
}

public struct SessionAttachment: Identifiable, Equatable, Codable, Sendable {
    public let id: String
    public let userID: String
    public let computerID: String
    /// Nil means personal storage. A personal file is also available in a Project.
    public let projectID: String?
    public let filename: String
    public let mimeType: String
    public let sizeBytes: UInt64

    public init(id: String, userID: String, computerID: String, projectID: String?,
                filename: String, mimeType: String, sizeBytes: UInt64) {
        self.id = id
        self.userID = userID
        self.computerID = computerID
        self.projectID = projectID
        self.filename = filename
        self.mimeType = mimeType
        self.sizeBytes = sizeBytes
    }

    public var isImage: Bool { mimeType.lowercased().hasPrefix("image/") }
    public var kind: String { isImage ? "image" : "file" }

    public func matches(projectID: String?) -> Bool {
        self.projectID == nil || (self.projectID == projectID && projectID?.isEmpty == false)
    }
}

public struct AttachmentPage: Sendable, Equatable {
    public let files: [SessionAttachment]
    public let nextCursor: String?

    public let createdAt: [String: Date]

    public init(files: [SessionAttachment], nextCursor: String? = nil, createdAt: [String: Date] = [:]) {
        self.createdAt = createdAt
        self.files = files
        self.nextCursor = nextCursor
    }
}

public protocol AttachmentPreviewServing: AttachmentServing {
    func preview(_ file: SessionAttachment, projectID: String?) async throws -> AttachmentPreview
}

public enum AttachmentPreview: Equatable, Sendable {
    case text(String)
    case image(Data)
    case unsupported
    case tooLarge
}

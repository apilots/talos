import Foundation

public protocol SideChatServing: SessionReading {
    func sideChats(rootID: String) async throws -> [SideChat]
    func followUpSide(rootID: String, submission: TurnSubmission, route: FollowUpRoute) async throws -> FollowUpReceipt
    func askSide(rootID: String, sideID: String?, submission: TurnSubmission) async throws -> SideAdmission
}

public struct SideAdmission: Sendable, Equatable {
    public let sessionID: String
    public let turnID: String

    public init(sessionID: String, turnID: String) {
        self.sessionID = sessionID
        self.turnID = turnID
    }
}

public struct SideChat: Sendable, Equatable, Identifiable {
    public let id: String
    public let title: String
    public let status: SessionChild.Status
    public let statusAt: Int64
    public let model: SessionModel
    public let effort: String?
    public let permission: SessionPermissionMode

    public init(id: String, title: String, status: SessionChild.Status, statusAt: Int64,
                model: SessionModel, effort: String?, permission: SessionPermissionMode) {
        self.id = id
        self.title = title
        self.status = status
        self.statusAt = statusAt
        self.model = model
        self.effort = effort
        self.permission = permission
    }
}

import Foundation

public struct PendingAction: Hashable, Sendable {
    public enum Request: Hashable, Sendable {
        case sandbox(tool: String, reason: Reason, scope: Scope, decisions: [Decision])
        case permission(title: String, description: String?, subject: Subject?, options: [PermissionOption])
        case question(header: String, prompt: String, options: [AnswerOption])
    }

    public enum Scope: Hashable, Sendable {
        case command(command: String, directory: String, risk: String?)
        case files(paths: [String], write: Bool)
        case network(String)
        case send(target: String, text: String)
        case forward(target: String, session: String, turn: String, message: String)
    }

    public enum Subject: Hashable, Sendable {
        case tool(callID: String, title: String?)
        case command(command: String, directory: String, toolCallID: String?, terminalID: String?)
        case other(String)
    }

    public enum Reason: String, Sendable {
        case sessionCommunication, networkAccess, fileSystemAccessOutsideWorkspace, sandboxBypass, riskyCommand
    }

    public enum Decision: String, Sendable { case allowOnce, deny, cancel }

    public struct PermissionOption: Hashable, Sendable, Identifiable {
        public enum Kind: String, Sendable { case allowOnce, allowAlways, rejectOnce, rejectAlways, unknown }
        public let id: String
        public let label: String
        public let kind: Kind

        public init(id: String, label: String, kind: Kind) {
            self.id = id
            self.label = label
            self.kind = kind
        }
    }

    public struct AnswerOption: Hashable, Sendable, Identifiable {
        public let id: String
        public let label: String
        public let description: String

        public init(id: String, label: String, description: String) {
            self.id = id
            self.label = label
            self.description = description
        }
    }

    public let sessionID: String
    public let turnID: String
    public let actionID: String
    public let callID: String
    public let itemID: String?
    public let request: Request

    public init(sessionID: String, turnID: String, actionID: String, callID: String,
                itemID: String? = nil, request: Request) {
        self.sessionID = sessionID
        self.turnID = turnID
        self.actionID = actionID
        self.callID = callID
        self.itemID = itemID
        self.request = request
    }

    public func allows(_ response: ActionResponse) -> Bool {
        switch (request, response) {
        case (.sandbox(_, _, _, let decisions), .decision(let decision)):
            decisions.contains(decision)
        case (.permission(_, _, _, let options), .option(let id)):
            options.contains { $0.id.utf8.elementsEqual(id.utf8) }
        case (.permission, .cancelPermission):
            true
        case (.question(_, _, let options), .option(let id)):
            options.contains { $0.id.utf8.elementsEqual(id.utf8) }
        case (.question, .answer(let text)):
            text.utf8.count <= 4096 && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        default:
            false
        }
    }
}

public enum ActionResponse: Hashable, Sendable {
    case decision(PendingAction.Decision)
    case option(String)
    case answer(String)
    case cancelPermission
}

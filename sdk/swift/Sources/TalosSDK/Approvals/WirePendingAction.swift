import TalosModels
import Foundation

/// Unsupported inputs leave the turn waiting without exposing an actionable control.
struct WirePendingAction: Decodable {
    private struct Action: Decodable {
        let actionId: String
        let callId: String
        let itemId: String?
        let state: String
        let params: Parameters
    }

    private let type: String
    private let action: Action?

    func domain(sessionID: String, turnID: String) throws -> PendingAction? {
        guard type == "userAction", let action, action.state == "pending",
              [sessionID, turnID, action.actionId, action.callId].allSatisfy(nonempty),
              let request = action.params.request else { return nil }
        return PendingAction(sessionID: sessionID, turnID: turnID, actionID: action.actionId,
                             callID: action.callId, itemID: action.itemId, request: request)
    }
}

private func nonempty(_ value: String) -> Bool {
    !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
}

private struct Parameters: Decodable {
    let request: PendingAction.Request?
    private enum Keys: CodingKey { case type, params }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Keys.self)
        switch try fields.decode(String.self, forKey: .type) {
        case "sandboxApproval":
            request = try fields.decode(Sandbox.self, forKey: .params).request
        case "externalPermission":
            request = try fields.decode(Permission.self, forKey: .params).request
        case "question":
            request = try fields.decode(Question.self, forKey: .params).request
        default:
            request = nil
        }
    }
}

private struct Sandbox: Decodable {
    let toolName: String
    let reason: String
    let presentation: Presentation
    let availableDecisions: [String]

    var request: PendingAction.Request? {
        let decisions = availableDecisions.compactMap(PendingAction.Decision.init(rawValue:))
        guard nonempty(toolName), let reason = PendingAction.Reason(rawValue: reason),
              let scope = presentation.scopeValue, !decisions.isEmpty,
              Set(decisions).count == availableDecisions.count else { return nil }
        return .sandbox(tool: toolName, reason: reason, scope: scope, decisions: decisions)
    }

    struct Presentation: Decodable {
        struct Input: Decodable {
            let type: String
            let text: String?
            let turn: TurnIdentity?
            let messageId: String?
        }
        let type: String
        let command, cwd, riskSummary, operation, scope, sessionId: String?
        let paths: [String]?
        let input: Input?

        var scopeValue: PendingAction.Scope? {
            switch type {
            case "command":
                guard let command, nonempty(command), let cwd, nonempty(cwd) else { return nil }
                return .command(command: command, directory: cwd, risk: riskSummary)
            case "network":
                guard let scope, nonempty(scope) else { return nil }
                return .network(scope)
            case "fileSystem":
                guard operation == "read" || operation == "write",
                      let paths, !paths.isEmpty, paths.allSatisfy(nonempty) else { return nil }
                return .files(paths: paths, write: operation == "write")
            case "sessionSend":
                guard let sessionId, nonempty(sessionId), let input else { return nil }
                if input.type == "text", let text = input.text, nonempty(text) {
                    return .send(target: sessionId, text: text)
                }
                guard input.type == "forward", let turn = input.turn, let message = input.messageId,
                      [turn.sessionId, turn.turnId, message].allSatisfy(nonempty) else { return nil }
                return .forward(target: sessionId, session: turn.sessionId, turn: turn.turnId, message: message)
            default: return nil
            }
        }
    }
}

private struct Permission: Decodable {
    struct Subject: Decodable {
        let type: String
        let command, cwd, toolCallId, terminalId, title, callId, kind: String?

        var value: PendingAction.Subject? {
            switch type {
            case "command":
                guard let command, nonempty(command), let cwd, nonempty(cwd) else { return nil }
                return .command(command: command, directory: cwd, toolCallID: toolCallId, terminalID: terminalId)
            case "toolCall":
                guard let callId, nonempty(callId) else { return nil }
                return .tool(callID: callId, title: title)
            case "other":
                guard let kind, nonempty(kind) else { return nil }
                return .other(kind)
            default: return nil
            }
        }
    }
    struct Option: Decodable {
        let id, label, kind: String
    }
    let title: String
    let description: String?
    let subject: Subject?
    let options: [Option]

    var request: PendingAction.Request? {
        let choices = options.compactMap { option -> PendingAction.PermissionOption? in
            guard let kind = PendingAction.PermissionOption.Kind(rawValue: option.kind),
                  nonempty(option.id), nonempty(option.label) else { return nil }
            return .init(id: option.id, label: option.label, kind: kind)
        }
        guard nonempty(title), subject == nil || subject?.value != nil,
              Set(choices.map(\.id)).count == options.count else { return nil }
        return .permission(title: title, description: description, subject: subject?.value, options: choices)
    }
}

private struct Question: Decodable {
    struct Option: Decodable {
        let id, label, description: String
    }
    let header, question: String
    let options: [Option]

    var request: PendingAction.Request? {
        guard nonempty(question), Set(options.map(\.id)).count == options.count,
              options.allSatisfy({ nonempty($0.id) && nonempty($0.label) }) else { return nil }
        return .question(header: header, prompt: question, options: options.map {
            .init(id: $0.id, label: $0.label, description: $0.description)
        })
    }
}

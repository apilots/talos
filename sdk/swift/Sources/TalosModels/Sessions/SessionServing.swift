import Foundation

public protocol SessionReading: Sendable {
    func snapshot(sessionID: String) async throws -> SessionSnapshot
    func updates(sessionID: String, after: String?) -> AsyncThrowingStream<SessionSnapshot, Error>
    func updates(sessionID: String, after: String?, keepListening: Bool) -> AsyncThrowingStream<SessionSnapshot, Error>
}

public extension SessionReading {
    func updates(sessionID: String, after: String?, keepListening: Bool) -> AsyncThrowingStream<SessionSnapshot, Error> {
        updates(sessionID: sessionID, after: after)
    }
}

/// A single account and Computer. A new scope requires a new client.
public protocol SessionServing: SessionReading, AutomationServing, ApprovalServing, ProjectServing, SubagentServing {
    func session(id: String) async throws -> SessionSummary
    func resolveSubmission(text: String, mode: AutomationMode?) async throws -> AutomationSubmission
    func prepareAutomation(text: String, mode: AutomationMode?) async throws -> AutomationActivation?
    func waitingForInput(sessionID: String) async throws -> Bool
    func recent(cursor: String?) async throws -> SessionPage
    func list(cursor: String?) async throws -> SessionPage
    func start(_ submission: TurnSubmission) async throws -> TurnAdmission
    func interrupt(sessionID: String, turnID: String) async throws
    func providers() async throws -> [AgentProvider]
    func models(provider: String) async throws -> [SessionModel]
}

public struct SessionPage: Equatable, Sendable {
    public let sessions: [SessionSummary]
    public let nextCursor: String?

    public init(sessions: [SessionSummary], nextCursor: String? = nil) {
        self.sessions = sessions
        self.nextCursor = nextCursor
    }
}

public struct SessionSummary: Identifiable, Equatable, Codable, Sendable {
    public let id: String
    public let title: String
    public let lastActivity: Date
    public let hasActiveTurn: Bool
    public let providerKind: String
    public let projectID: String?

    public let sessionKind: String?

    /// Absent when this response did not report a pin state.
    public let pinned: Bool?

    public init(id: String, title: String, lastActivity: Date, hasActiveTurn: Bool, providerKind: String,
                projectID: String? = nil, pinned: Bool? = nil, sessionKind: String? = nil) {
        self.sessionKind = sessionKind
        self.pinned = pinned
        self.id = id
        self.title = title
        self.lastActivity = lastActivity
        self.hasActiveTurn = hasActiveTurn
        self.providerKind = providerKind
        self.projectID = projectID
    }
}

public struct TurnProcessTiming: Equatable, Sendable {
    public enum Outcome: Equatable, Sendable { case worked, failed, interrupted, stopped }

    public let startedAt: Date?
    public let durationMS: UInt64?
    public let outcome: Outcome
    public let endedNormally: Bool

    public init(startedAt: Date? = nil, durationMS: UInt64? = nil, outcome: Outcome = .worked, endedNormally: Bool = true) {
        self.startedAt = startedAt
        self.durationMS = durationMS
        self.outcome = outcome
        self.endedNormally = endedNormally
    }
}

public struct SessionCompaction: Equatable, Sendable {
    public let turnID, messageID, blockID: String
    public let stage, trigger, status: String
    public let outcome: String?

    public init(turnID: String, messageID: String, blockID: String, stage: String, trigger: String,
                status: String, outcome: String? = nil) {
        self.turnID = turnID
        self.messageID = messageID
        self.blockID = blockID
        self.stage = stage
        self.trigger = trigger
        self.status = status
        self.outcome = outcome
    }
}

public enum TurnFailureReason: Equatable, Sendable {
    case missingDecision, invalidDecision, staleDecision, decisionTooLong, attachment
    case codexThreadActiveWriter
    case acpOperation, authentication, unavailable, permission, timeout, limit, context, modelNotConfigured
    case invalidRequest, cancelled, unknown
}

/// A delivered Primary reply or a non-cancellation failure, never just a finished Turn.
public struct PrimaryCompletion: Equatable, Sendable {
    public let turnID: String
    public let occurredAt: Date
    public let failed: Bool

    public init(turnID: String, occurredAt: Date, failed: Bool) {
        self.turnID = turnID
        self.occurredAt = occurredAt
        self.failed = failed
    }
}

public struct SessionSnapshot: Equatable, Sendable {
    public let turnFailures: [String: TurnFailureReason]
    public let compaction: SessionCompaction?
    public let processTimings: [String: TurnProcessTiming]
    public let agentReceipts: [AgentReceipt]
    public let messages: [SessionMessage]
    public let activeTurnID: String?
    public let waitingForInput: Bool
    public let lastEventID: String?
    public let completedTurnIDs: [String]
    public let primaryCompletion: PrimaryCompletion?
    public let cancellationRequested: Bool
    public let executions: [TurnExecution]
    public let pendingAction: PendingAction?
    public let historyGeneration: UInt64?
    public let olderCursor: String?
    public let acceptsSteering: Bool
    public let queueRevision: UInt64?

    public init(messages: [SessionMessage], activeTurnID: String? = nil, waitingForInput: Bool = false,
                lastEventID: String? = nil, completedTurnIDs: [String] = [],
                executions: [TurnExecution] = [], pendingAction: PendingAction? = nil,
                historyGeneration: UInt64? = nil, olderCursor: String? = nil,
                acceptsSteering: Bool = false, queueRevision: UInt64? = nil,
                agentReceipts: [AgentReceipt] = [], processTimings: [String: TurnProcessTiming] = [:],
                compaction: SessionCompaction? = nil, turnFailures: [String: TurnFailureReason] = [:],
                primaryCompletion: PrimaryCompletion? = nil, cancellationRequested: Bool = false) {
        self.cancellationRequested = activeTurnID != nil && cancellationRequested
        self.primaryCompletion = primaryCompletion
        self.turnFailures = turnFailures
        self.compaction = compaction
        self.processTimings = processTimings
        self.agentReceipts = agentReceipts
        self.historyGeneration = historyGeneration
        self.olderCursor = olderCursor
        self.acceptsSteering = acceptsSteering && activeTurnID != nil && !waitingForInput && pendingAction == nil
        self.queueRevision = queueRevision
        self.messages = messages
        self.activeTurnID = activeTurnID
        self.waitingForInput = waitingForInput
        self.lastEventID = lastEventID
        self.completedTurnIDs = completedTurnIDs
        self.executions = executions
        self.pendingAction = pendingAction
    }
}

public struct TurnMetrics: Equatable, Codable, Sendable {
    public let inputTokens, outputTokens, totalTokens: Int
    public let modelRounds, toolCalls, toolErrors: Int
    public let durationMS: UInt64?

    /// Average output throughput across the complete turn.
    public var tokensPerSecond: Double? {
        guard let durationMS, durationMS > 0 else { return nil }
        return Double(outputTokens) * 1_000 / Double(durationMS)
    }

    public init(inputTokens: Int = 0, outputTokens: Int = 0, totalTokens: Int = 0,
                modelRounds: Int = 0, toolCalls: Int = 0, toolErrors: Int = 0, durationMS: UInt64? = nil) {
        self.inputTokens = inputTokens
        self.outputTokens = outputTokens
        self.totalTokens = totalTokens
        self.modelRounds = modelRounds
        self.toolCalls = toolCalls
        self.toolErrors = toolErrors
        self.durationMS = durationMS
    }
}

public struct SessionMessage: Identifiable, Equatable, Codable, Sendable {
    /// Match a turn input receipt to its projected transcript message.
    public static func projectedID(turnID: String, messageID: String) -> String {
        "\(turnID.utf8.count):\(turnID):\(messageID)"
    }

    public enum Role: String, Codable, Sendable { case user, assistant, system, subagentReport }

    public enum Part: Equatable, Codable, Sendable {
        case text(String), file, fileReference(String), audio, video, turnFailed
    }

    public let id: String
    public let role: Role
    public let parts: [Part]
    public let turnID: String?
    public let steering: SteeringStatus?
    public let mode: AutomationMode?

    // Optional to keep messages persisted before answer metadata decodable.
    private struct Answer: Equatable, Codable, Sendable {
        let isLast: Bool
        let completedAt: Date?
        let metrics: TurnMetrics?
    }
    private let answer: Answer?
    private let commentary: Bool?

    public var isCommentary: Bool { commentary == true }

    public var isFinalAnswer: Bool { answer != nil }
    public var isLastFinalAnswer: Bool { answer?.isLast == true }
    public var completedAt: Date? { answer?.completedAt }
    public var metrics: TurnMetrics? { answer?.metrics }

    public var text: String {
        parts.compactMap { if case .text(let value) = $0 { value } else { nil } }.joined(separator: "\n")
    }

    public init(id: String, role: Role, text: String, turnID: String? = nil, mode: AutomationMode? = nil,
                isFinalAnswer: Bool = false, isLastFinalAnswer: Bool = false,
                completedAt: Date? = nil, metrics: TurnMetrics? = nil, isCommentary: Bool = false,
                steering: SteeringStatus? = nil) {
        self.init(id: id, role: role, parts: [.text(text)], turnID: turnID, mode: mode,
                  isFinalAnswer: isFinalAnswer, isLastFinalAnswer: isLastFinalAnswer,
                  completedAt: completedAt, metrics: metrics, isCommentary: isCommentary, steering: steering)
    }

    public init(id: String, role: Role, parts: [Part], turnID: String? = nil, mode: AutomationMode? = nil,
                isFinalAnswer: Bool = false, isLastFinalAnswer: Bool = false,
                completedAt: Date? = nil, metrics: TurnMetrics? = nil, isCommentary: Bool = false,
                steering: SteeringStatus? = nil) {
        commentary = role == .assistant && !isFinalAnswer && isCommentary ? true : nil
        answer = role == .assistant && isFinalAnswer
            ? Answer(isLast: isLastFinalAnswer, completedAt: completedAt, metrics: isLastFinalAnswer ? metrics : nil)
            : nil
        self.steering = steering
        self.mode = mode
        self.turnID = turnID
        self.id = id
        self.role = role
        self.parts = parts
    }

    /// Only the trailing slice owns the answer footer.
    public func slice(_ range: Range<Int>, id: String) -> Self {
        let tail = range.upperBound == parts.endIndex
        return Self(id: id, role: role, parts: Array(parts[range]), turnID: turnID, mode: mode,
                    isFinalAnswer: tail && isFinalAnswer, isLastFinalAnswer: isLastFinalAnswer,
                    completedAt: completedAt, metrics: metrics, isCommentary: isCommentary, steering: steering)
    }
}

public struct TurnSubmission: Equatable, Codable, Sendable {
    public let sessionID: String
    public let requestID: String
    public let followUpTurnID: String?
    public let text: String
    /// Supplied only when creating a Session. Existing Sessions keep their Provider.
    public let providerKind: String?
    public let model: SessionModel?
    public let effort: String?
    public let projectID: String?
    public let gitPlacement: SessionGitPlacement?
    public let activation: AutomationActivation?
    public let permissionMode: SessionPermissionMode?
    // Missing from drafts persisted before attachment support.
    private let files: [SessionAttachment]?
    public var attachments: [SessionAttachment] { files ?? [] }

    public init(sessionID: String, requestID: String, text: String, providerKind: String? = nil,
                model: SessionModel? = nil, effort: String? = nil, projectID: String? = nil,
                gitPlacement: SessionGitPlacement? = nil, activation: AutomationActivation? = nil, permissionMode: SessionPermissionMode? = nil,
                attachments: [SessionAttachment] = [], followUpTurnID: String? = nil) {
        self.followUpTurnID = followUpTurnID
        self.sessionID = sessionID
        self.requestID = requestID
        self.text = text
        self.providerKind = providerKind
        self.projectID = projectID
        self.model = model
        self.effort = effort
        self.gitPlacement = gitPlacement
        self.activation = activation
        self.permissionMode = permissionMode
        files = attachments.isEmpty ? nil : attachments
    }
}

public struct TurnAdmission: Equatable, Sendable {
    public enum Status: String, Codable, Sendable { case accepted, pending, failed, failedNoFirstEvent }

    public let turnID: String
    public let status: Status

    public let messageID: String?

    public init(turnID: String, status: Status, messageID: String? = nil) {
        self.messageID = messageID?.isEmpty == false ? messageID : nil
        self.turnID = turnID
        self.status = status
    }
}

public struct AgentProvider: Identifiable, Equatable, Codable, Sendable {
    public let id: String
    public let name: String

    public init(id: String, name: String) {
        self.id = id
        self.name = name
    }
}

public struct SessionModel: Identifiable, Equatable, Codable, Sendable {
    public var id: String { "\(provider.utf8.count):\(provider):\(modelID)" }
    public let provider: String
    public let modelID: String
    public let name: String
    public let efforts: [String]
    public let defaultEffort: String?
    public let providerManaged: Bool
    private let supportedAttachments: [String]?
    public var attachmentKinds: [String] { supportedAttachments ?? [] }

    public func supports(_ attachment: SessionAttachment) -> Bool {
        attachmentKinds.contains(attachment.kind)
    }

    public init(provider: String, modelID: String, name: String, efforts: [String] = [],
                defaultEffort: String? = nil, providerManaged: Bool = false, attachmentKinds: [String] = []) {
        self.provider = provider
        self.modelID = modelID
        self.name = name
        self.efforts = efforts
        self.defaultEffort = defaultEffort
        self.providerManaged = providerManaged
        supportedAttachments = attachmentKinds.isEmpty ? nil : attachmentKinds
    }
}

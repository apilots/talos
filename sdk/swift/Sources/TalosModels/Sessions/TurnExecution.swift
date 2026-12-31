/// The tool activity of one turn, ordered by first occurrence, not completion time.
public struct TurnExecution: Equatable, Sendable, Identifiable {
    public enum State: Equatable, Sendable { case running, waiting, cancelling, completed, failed }

    /// Activity between visible message parts. Offsets are local to this turn,
    /// so prepending older history never changes transcript positions.
    public struct Segment: Equatable, Sendable {
        public let sourceID: String?
        public let afterPartCount: Int
        public let stepRange: Range<Int>
        public let summary: String?
        public let hasReasoning: Bool
        public let isThinking: Bool
        public let publicReasoning: String?
        public let notice: String?

        public init(afterPartCount: Int, stepRange: Range<Int>, summary: String? = nil,
                    hasReasoning: Bool = false, isThinking: Bool = false,
                    publicReasoning: String? = nil, notice: String? = nil, sourceID: String? = nil) {
            self.sourceID = sourceID
            self.publicReasoning = publicReasoning
            self.notice = notice
            self.afterPartCount = afterPartCount
            self.stepRange = stepRange
            self.summary = summary
            self.hasReasoning = hasReasoning
            self.isThinking = isThinking
        }
    }

    public let segments: [Segment]
    public let turnID: String
    public let id: String
    public let state: State
    public let summary: String?
    public let steps: [ExecutionStep]

    /// Only the public AgentReasoning text is eligible for this preview.
    public let publicReasoning: String?
    public let hasReasoning: Bool
    public let isThinking: Bool

    public init(turnID: String, state: State, steps: [ExecutionStep], summary: String? = nil,
                hasReasoning: Bool = false, isThinking: Bool = false,
                publicReasoning: String? = nil, segments: [Segment] = [], id: String? = nil) {
        self.publicReasoning = publicReasoning
        self.id = id ?? turnID
        self.segments = segments
        self.hasReasoning = hasReasoning
        self.isThinking = isThinking
        self.turnID = turnID
        self.state = state
        self.steps = steps
        self.summary = summary
    }
}

public struct ExecutionStep: Equatable, Sendable, Identifiable {
    public enum State: Equatable, Sendable { case queued, running, waiting, completed, failed, cancelled, unknown }

    public let id: String
    public let tool: String
    public let state: State
    public let input: String?
    public let output: String?
    public let fileIDs: [String]
    public let durationMS: UInt64?
    public let exitCode: Int?
    /// Zero-based line offset for a single file read with a path on the first output line.
    public let fileOffset: Int?

    public init(id: String, tool: String, state: State, input: String? = nil, output: String? = nil,
                durationMS: UInt64? = nil, fileIDs: [String] = [], exitCode: Int? = nil, fileOffset: Int? = nil) {
        self.exitCode = exitCode
        self.fileOffset = fileOffset
        self.fileIDs = fileIDs
        self.id = id
        self.tool = tool
        self.state = state
        self.input = input
        self.output = output
        self.durationMS = durationMS
    }
}

import TalosUI
import TalosModels

/// A tool-only turn must keep its place between two text turns.
package enum TranscriptItem: Identifiable, Equatable {
    case message(SessionMessage)
    case execution(TurnExecution)

    package var id: String {
        switch self {
        case .message(let message): "message:" + message.id
        case .execution(let execution): "execution:" + execution.id
        }
    }

    private var replyTurn: String? {
        switch self {
        case .message(let message): message.role == .user ? nil : message.turnID
        case .execution(let execution): execution.turnID
        }
    }

    package func startsReply(after previous: TranscriptItem?) -> Bool {
        guard let replyTurn else { return true }
        return previous?.replyTurn != replyTurn
    }

    package static func replyStarts(_ items: [Self]) -> Set<String> {
        var previous: Self?
        var starts: Set<String> = []
        for item in items {
            if case .message(let message) = item, message.role == .system || message.role == .subagentReport { continue }
            if item.startsReply(after: previous) { starts.insert(item.id) }
            previous = item
        }
        return starts
    }

    /// Child orchestration has its own tray and history. Preserve the SDK's complete record.
    private static let childTools: Set<String> = [
        "spawn_agent", "send_message", "wait_agent", "interrupt_agent", "followup_task", "list_agents"
    ]

    private static func activity(_ item: TurnExecution, messages: [SessionMessage]) -> [Int: [Self]] {
        // Earlier SDK snapshots have no block positions. Keep their original order.
        let segments = item.segments.isEmpty ? [TurnExecution.Segment(
            afterPartCount: messages.prefix { $0.role == .user }.reduce(0) { $0 + $1.parts.count },
            stepRange: item.steps.indices, summary: item.summary, hasReasoning: item.hasReasoning,
            isThinking: item.isThinking, publicReasoning: item.publicReasoning
        )] : item.segments
        var result: [Int: [Self]] = [:]
        let visibleParts = messages.reduce(0) { $0 + $1.parts.count }
        let onlyChildren = !item.steps.isEmpty && item.steps.allSatisfy { childTools.contains($0.tool) }
        for (index, part) in segments.enumerated() {
            let source = part.sourceID ?? String(index)
            let id = item.segments.isEmpty ? item.id : "\(item.turnID.utf8.count):\(item.turnID):\(source)"
            if let notice = part.notice {
                result[part.afterPartCount, default: []].append(
                    .message(SessionMessage(id: "notice:" + id, role: .system, text: notice, turnID: item.turnID))
                )
                continue
            }
            let range = part.stepRange.clamped(to: item.steps.indices)
            let steps = item.steps[range].filter { !childTools.contains($0.tool) }
            let summary = onlyChildren || (steps.isEmpty && !range.isEmpty) ? nil : part.summary
            guard !steps.isEmpty || summary != nil || part.hasReasoning else { continue }
            let settled = !part.isThinking && steps.allSatisfy { [.completed, .failed, .cancelled].contains($0.state) }
            let earlier = !item.segments.isEmpty && (index + 1 < segments.count || part.afterPartCount < visibleParts)
            result[part.afterPartCount, default: []].append(.execution(TurnExecution(
                turnID: item.turnID, state: earlier && settled ? .completed : item.state, steps: steps, summary: summary,
                hasReasoning: part.hasReasoning, isThinking: part.isThinking,
                publicReasoning: part.publicReasoning, id: id
            )))
        }
        return result
    }

    package static func ordered(_ snapshot: SessionSnapshot) -> [Self] {
        guard !snapshot.executions.isEmpty else { return snapshot.messages.map(Self.message) }
        let tools = Dictionary(snapshot.executions.map { ($0.turnID, $0) }, uniquingKeysWith: { _, last in last })
        let groups = Dictionary(grouping: snapshot.messages, by: \.turnID)
        let turns = snapshot.completedTurnIDs + [snapshot.activeTurnID].compactMap { $0 }
        var result: [Self] = []
        var visited = Set<String>()
        for turn in turns where visited.insert(turn).inserted {
            let messages = groups[turn] ?? []
            let activity = tools[turn].map { Self.activity($0, messages: messages) } ?? [:]
            var offset = 0
            result += activity[0] ?? []
            for message in messages {
                var start = 0
                func appendMessage(until end: Int) {
                    guard start < end else { return }
                    if start == 0 && end == message.parts.count {
                        result.append(.message(message))
                    } else {
                        let id = start == 0 ? message.id : "part:\(message.id.utf8.count):\(message.id):\(start)"
                        result.append(.message(message.slice(start..<end, id: id)))
                    }
                    start = end
                }
                for index in message.parts.indices {
                    offset += 1
                    if let rows = activity[offset] {
                        appendMessage(until: index + 1)
                        result += rows
                    }
                }
                appendMessage(until: message.parts.count)
            }
        }
        for message in snapshot.messages where !visited.contains(message.turnID ?? "") {
            result.append(.message(message))
        }
        return result
    }
}

#if os(iOS)
import SwiftUI

package extension SessionMessage {
    func displayText(locale: Locale) -> String {
        parts.map { part in
            switch part {
            case .text(let value): value
            case .turnFailed: talosLocalized("任务未完成", locale: locale)
            case .file, .fileReference: talosLocalized("［文件］", locale: locale)
            case .audio: talosLocalized("［音频］", locale: locale)
            case .video: talosLocalized("［视频］", locale: locale)
            }
        }.joined(separator: "\n")
    }
}

@MainActor
package struct Transcript<UserContent: View>: View {
    @Environment(\.locale) private var locale
    private let snapshot: SessionSnapshot
    private let author: String
    private let providerID: String
    private let paused: Bool

    private let openFile: ((FilePreviewTarget) -> Void)?

    private let fork: ((String) async throws -> Void)?
    private let userContent: (SessionMessage) -> UserContent

    package init(snapshot: SessionSnapshot, author: String = "Talos", providerID: String = "kernel",
                 paused: Bool = false, openFile: ((FilePreviewTarget) -> Void)? = nil,
                 fork: ((String) async throws -> Void)? = nil,
                 @ViewBuilder userContent: @escaping (SessionMessage) -> UserContent) {
        self.fork = fork
        self.userContent = userContent
        self.openFile = openFile
        self.snapshot = snapshot
        self.author = author
        self.providerID = providerID
        self.paused = paused
    }

    package var body: some View {
        let items = TranscriptItem.ordered(snapshot)
        let starts = TranscriptItem.replyStarts(items)
        let activityRows = TurnActivityRow.rows(items, snapshot: snapshot)
        ForEach(activityRows) { row in
            // Keep a single child per item so LazyVStack can skip off-screen rows.
            VStack(alignment: .leading, spacing: 0) {
                switch row {
                case .activity(let activity):
                    VStack(alignment: .leading, spacing: 2) {
                        if starts.contains(activity.id) { authorLabel }
                        TurnActivityView(activity: activity, paused: paused) { item in
                            transcriptItem(item, startsReply: false, grouped: true)
                        }
                    }
                case .item(let item):
                    transcriptItem(item, startsReply: starts.contains(item.id))
                }
            }
            .id(row.id)
        }
    }

    @ViewBuilder private func transcriptItem(_ item: TranscriptItem, startsReply: Bool,
                                             grouped: Bool = false) -> some View {
        switch item {
        case .message(let message) where message.role == .user:
            userContent(message)
        case .message(let message):
            VStack(alignment: .leading, spacing: 6) {
                messageBody(message, startsReply: startsReply)
                if message.role != .subagentReport {
                    fileButtons(FilePreviewTarget.references(in: message))
                }
                if message.showsAnswerActions(in: snapshot) {
                    ReplyFooter(message: message, fork: fork)
                }
            }
        case .execution(let execution):
            VStack(alignment: .leading, spacing: 3) {
                if startsReply { authorLabel }
                ExecutionView(execution: execution,
                              latest: execution.turnID == (snapshot.activeTurnID ?? snapshot.completedTurnIDs.last),
                              grouped: grouped)
                fileButtons(FilePreviewTarget.unique(execution.steps.flatMap(\.fileIDs)))
            }
        }
    }

    @ViewBuilder private func fileButtons(_ targets: [FilePreviewTarget]) -> some View {
        if let openFile {
            ForEach(targets) { file in
                Button { openFile(file) } label: {
                    HStack(spacing: 10) {
                        Image(systemName: "doc.text").foregroundStyle(TalosPalette.blue)
                        Text("预览文件 \(file.id)")
                            .font(.subheadline.weight(.medium)).lineLimit(2).truncationMode(.middle)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(TalosPalette.muted)
                    }
                    .padding(12).frame(minHeight: 44)
                    .overlay(RoundedRectangle(cornerRadius: 15).strokeBorder(TalosPalette.line, lineWidth: 1))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain).foregroundStyle(TalosPalette.ink)
            }
        }
    }

    @ViewBuilder private func messageBody(_ message: SessionMessage, startsReply: Bool) -> some View {
        switch message.role {
        case .user: EmptyView()
        case .subagentReport: SubagentReportRow(text: message.displayText(locale: locale))
        case .assistant:
            VStack(alignment: .leading, spacing: 5) {
                if startsReply {
                    authorLabel
                }
                AssistantMarkdown(message.displayText(locale: locale)).equatable()
            }
        case .system:
            Text(verbatim: message.displayText(locale: locale)).font(.footnote).foregroundStyle(.secondary)
        }
    }

    private var authorLabel: some View {
        HStack(spacing: 7) {
            ProviderIcon(id: providerID, size: 24)
            Text(verbatim: author).font(.subheadline.weight(.semibold)).foregroundStyle(TalosPalette.ink)
        }
    }
}

package extension Transcript where UserContent == UserBubble {
    init(snapshot: SessionSnapshot, author: String = "Talos", fork: ((String) async throws -> Void)? = nil) {
        self.init(snapshot: snapshot, author: author, fork: fork) { UserBubble(message: $0) }
    }
}

/// Display the attributed payload verbatim, without Markdown links or reply controls.
package struct SubagentReportRow: View {
    let text: String

    package init(text: String) { self.text = text }

    package var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("子代理报告", systemImage: "person.2")
                .font(.caption.weight(.semibold))
            Text(verbatim: text).font(.callout).lineSpacing(3)
        }
        .foregroundStyle(TalosPalette.dim)
        .padding(.vertical, 8)
        .padding(.leading, 12)
        .overlay(alignment: .leading) {
            Capsule().fill(TalosPalette.line).frame(width: 3)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("session.subagentReport")
    }
}

package struct UserBubble: View {
    @Environment(\.locale) private var locale
    private let message: SessionMessage?

    package init(message: SessionMessage) {
        self.message = message
        text = ""
        mode = message.mode
    }
    private let text: String

    private let mode: AutomationMode?
    package init(text: String, mode: AutomationMode? = nil) {
        self.message = nil
        self.text = text
        self.mode = mode
    }

    package var body: some View {
        HStack {
            Spacer(minLength: 44)
            VStack(alignment: .trailing, spacing: 5) {
                let content = message?.displayText(locale: locale) ?? text
                if !content.isEmpty {
                    Text(verbatim: content)
                    .font(.callout).lineSpacing(6).foregroundStyle(TalosPalette.bubbleText)
                    .textSelection(.enabled)
                    .padding(.vertical, 12).padding(.horizontal, 16)
                    .background(TalosPalette.bubble, in: UnevenRoundedRectangle(
                        topLeadingRadius: 20, bottomLeadingRadius: 20, bottomTrailingRadius: 7, topTrailingRadius: 20))
                }
                if let mode {
                    Label(mode == .goal ? "Goal" : "Loop", systemImage: mode == .goal ? SessionIcons.goal : SessionIcons.loop)
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
        }
    }
}
#endif

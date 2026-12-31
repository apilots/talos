import TalosModels
import TalosWire
import Foundation

/// Keep previews bounded and discard credential-bearing previews as a unit.
/// Never stringify arbitrary arguments, JSON results, stderr or provider failures.
private func preview(_ value: String?, truncated: Bool = false) -> String? {
    guard let value, !value.isEmpty else { return nil }
    let markers = #"(?i)authorization|cookie|xox[baprs]-|github_pat_|bearer\s|password|passwd|passphrase|secret|token|api[-_ ]?key|private[-_ ]?key|credential|://[^\s/]+@|sk-[a-z0-9_-]{12}|gh[pousr]_|AKIA[A-Z0-9]{16}|eyJ[\w-]+\.[\w-]+|\.env\b|--?u\s+\S+:"#
    guard value.range(of: markers, options: .regularExpression) == nil else { return nil }
    let prefix = value.prefix(4096)
    return String(prefix) + (truncated || prefix.endIndex < value.endIndex ? "\n…" : "")
}

struct WireToolProgress: Decodable {
    let kind: String
    let text: String
}

struct WireToolCall: Decodable {
    private struct Arguments: Decodable {
        struct Value: Decodable {
            let command, cmd, path, file_path, file: String?
            let query, pattern, glob, url, domain: String?

            func target(for name: String) -> String? {
                switch name.lowercased() {
                case "bash", "shell", "exec", "command": return command ?? cmd
                case "read", "write", "edit": return path ?? file_path ?? file
                case "grep", "search": return pattern ?? query
                case "glob": return pattern ?? glob
                case "toolsearch", "tool_search": return query
                case "websearch", "web_search", "webfetch", "web_fetch": return url ?? domain ?? query
                default: return nil
                }
            }
        }
        let state: String
        let value: Value?
    }

    private enum Keys: CodingKey { case name, callId, arguments, progress }
    let name: String
    let callId: String
    let input: String?
    private var status: String?
    private var stdout: String? = ""
    var streamedOutput: String? { stdout == "" ? nil : stdout }
    var progress: String? { stdout == "" ? status : stdout }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Keys.self)
        name = preview(try fields.decode(String.self, forKey: .name)) ?? ""
        callId = try fields.decode(String.self, forKey: .callId)
        // A provider may send an opaque payload or an incomplete JSON fragment.
        let arguments = try? fields.decode(Arguments.self, forKey: .arguments)
        let value = arguments?.state == "complete" ? arguments?.value : nil
        input = preview(value?.target(for: name))
        for observation in try fields.decodeIfPresent([WireToolProgress].self, forKey: .progress) ?? [] {
            observe(observation)
        }
    }

    mutating func observe(_ observation: WireToolProgress) {
        switch observation.kind {
        case "status": status = preview(observation.text)
        case "stdout":
            // Chunks are contiguous. Check credentials across boundaries and never
            // resume with the unmarked suffix of a previously rejected stream.
            guard let stdout, !observation.text.isEmpty, stdout.count <= 4096 else { return }
            self.stdout = preview(stdout + observation.text)
        default: break
        }
    }
}

struct WireToolResult: Decodable {
    private struct Metrics: Decodable { let executionDurationMs: Double? }
    private struct FileDiff: Decodable {
        struct Hunk: Decodable {
            struct Line: Decodable { let kind, text: String }
            let lines: [Line]
        }
        let path: String
        let hunks: [Hunk]
        let truncated: Bool

        var display: String {
            var rows = [path]
            for hunk in hunks {
                for line in hunk.lines {
                    if line.kind == "context" { rows.append("  " + line.text) }
                    if line.kind == "added" { rows.append("+ " + line.text) }
                    if line.kind == "removed" { rows.append("- " + line.text) }
                }
            }
            if truncated { rows.append("…") }
            return rows.joined(separator: "\n")
        }
    }

    private struct SearchMatch: Decodable {
        let path, text: String
        let line: UInt32
        let before, after: [String]?

        var display: String {
            let preceding = (before ?? []).suffix(2).map { "  " + $0 }
            let following = (after ?? []).prefix(2).map { "  " + $0 }
            return (preceding + ["\(path):\(line) \(text)"] + following).joined(separator: "\n")
        }
    }

    private struct Catalog: Decodable {
        struct Entry: Decodable {
            let public_name: String
            let description: String?
        }
        private struct Response: Decodable { let matches: [Entry] }
        let entries: [Entry]

        init(from decoder: Decoder) throws {
            // Other tools may return any JSON value, including scalars.
            entries = (try? Response(from: decoder))?.matches ?? []
        }
    }

    private struct Collaboration: Decodable {
        let summary: String?

        init(from decoder: Decoder) throws {
            guard case .sendMessage(let result)? = try? Wire.CollaborationToolResult(from: decoder),
                  result.accepted else { summary = nil; return }
            let toParent = result.turn.sessionId == result.subagent.parent.sessionId
            let path = result.subagent.path
            let title = toParent ? "Sent message to parent\nfrom: \(path)" : "Message accepted by \(path)"
            summary = "\(title)\nsession: \(result.turn.sessionId)\nturn: \(result.turn.turnId)"
        }
    }

    private struct Item: Decodable {
        let result: Collaboration?
        let type: String
        let text, stdout, status, path, content, fileId: String?
        let truncated: Bool?
        let files: [FileDiff]?

        let value: Catalog?
        let matches: [SearchMatch]?
        let title, source_domain, url, snippet, message: String?
        let offset, exit_code: Int?
        let more_available, partial: Bool?

        func display(for tool: String) -> String? {
            switch type {
            case "json" where tool == "ToolSearch" || tool == "tool_search":
                return value?.entries.map { entry in
                    [entry.public_name, entry.description].compactMap { $0 }.joined(separator: " · ")
                }.joined(separator: "\n")
            case "subagent_result": return result?.summary
            case "search_results": return matches?.map(\.display).joined(separator: "\n")
            case "web_reference":
                return [title, source_domain, url, snippet].compactMap { $0 }.joined(separator: "\n")
            case "progress": return message
            case "text": return text
            case "bash_output": return stdout
            case "file_read": return [path, content].compactMap { $0 }.joined(separator: "\n")
            case "diff": return files?.map(\.display).joined(separator: "\n")
            default: return nil
            }
        }
    }

    private enum Keys: CodingKey { case callId, toolName, isError, content, metrics }
    let callId: String
    let toolName: String
    private(set) var fileIDs: [String] = []
    let output: String?
    let state: ExecutionStep.State
    let durationMS: UInt64?
    private(set) var needsStreamedOutput = false
    private(set) var exitCode: Int?
    private(set) var fileOffset: Int?

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: Keys.self)
        callId = try fields.decode(String.self, forKey: .callId)
        toolName = preview(try fields.decode(String.self, forKey: .toolName)) ?? ""
        // The Gateway reports fractional milliseconds. Round only at the presentation boundary.
        let elapsed = try fields.decodeIfPresent(Metrics.self, forKey: .metrics)?.executionDurationMs
        durationMS = elapsed.flatMap { $0 >= 0 ? UInt64(exactly: $0.rounded()) : nil }
        let isError = try fields.decode(Bool.self, forKey: .isError)
        let items = isError ? (try? fields.decode([Item].self, forKey: .content)) ?? []
                            : try fields.decode([Item].self, forKey: .content)
        let command = items.last(where: { $0.type == "bash_output" })
        exitCode = command?.exit_code
        if isError {
            state = .failed
            output = nil
            return
        }
        switch command?.status {
        case "failed", "timed_out": state = .failed
        case "cancelled": state = .cancelled
        case "queued": state = .queued
        case "running": state = .running
        default: state = .completed
        }
        if state == .completed {
            fileIDs = items.compactMap { $0.type == "image" ? $0.fileId : nil }
        }
        let tool = toolName
        let body: String
        if command != nil {
            body = items.filter { $0.type == "bash_output" }.compactMap(\.stdout)
                .filter { !$0.isEmpty }.joined(separator: "\n")
            needsStreamedOutput = body.isEmpty && state != .failed
        } else {
            body = items.compactMap { $0.display(for: tool) }.joined(separator: "\n")
        }
        output = state == .failed ? nil : preview(body, truncated: items.contains {
            $0.truncated == true || $0.more_available == true || $0.partial == true
        })
        if output != nil, items.count == 1, let read = items.first, read.type == "file_read",
           read.path != nil, let offset = read.offset, (0...Int.max - 4096).contains(offset) {
            fileOffset = offset
        }
    }
}

extension TurnExecution {
    /// Results may arrive in a different message or finish in parallel.
    static func project(turnID: String, messages: [WireMessage], state: State) -> TurnExecution? {
        var summaries = [String]()
        var reasoning = [String]()
        var hasReasoning = false
        var isThinking = false
        var order: [String] = []
        var calls: [String: WireToolCall] = [:]
        var results: [String: WireToolResult] = [:]
        var statuses: [String: String] = [:]
        var segments = [Segment]()
        var partCount = 0
        var start = 0
        var sourceID: String?

        func endSegment() {
            guard start < order.count || !summaries.isEmpty || hasReasoning else { return }
            let summary = summaries.isEmpty ? nil : summaries.joined(separator: "\n\n")
            segments.append(Segment(afterPartCount: partCount, stepRange: start..<order.count,
                                    summary: summary, hasReasoning: hasReasoning, isThinking: isThinking,
                                    publicReasoning: reasoning.isEmpty ? nil : reasoning.joined(separator: "\n\n"),
                                    sourceID: sourceID))
            sourceID = nil
            start = order.count
            summaries.removeAll()
            reasoning.removeAll()
            hasReasoning = false
            isThinking = false
        }

        for message in messages {
            for block in message.blocks {
                if message.visiblePart(block) != nil {
                    endSegment()
                    partCount += 1
                    continue
                }
                let content = block.content
                let blockID = "\(message.messageId.utf8.count):\(message.messageId):\(block.blockId)"
                if (message.role == "agent" || message.role == "system"), let notice = preview(content.notice) {
                    endSegment()
                    segments.append(Segment(afterPartCount: partCount, stepRange: start..<start,
                                            notice: notice, sourceID: blockID))
                }
                guard message.role == "agent" || message.role == "tool" else { continue }
                if content.type == "reasoning", message.role == "agent" {
                    if start < order.count || !summaries.isEmpty { endSegment() }
                    if sourceID == nil { sourceID = blockID }
                    hasReasoning = true
                    if let text = preview(content.publicReasoning) { reasoning.append(text) }
                    if state == .running && block.status == "running" { isThinking = true }
                }
                if content.type == "executionSummary", message.role == "agent" {
                    if let text = preview(content.text) {
                        if start < order.count { endSegment() }
                        if sourceID == nil { sourceID = blockID }
                        summaries.append(text)
                    }
                }
                guard let id = content.call?.callId ?? content.result?.callId, !id.isEmpty else { continue }
                if calls[id] == nil && results[id] == nil {
                    if sourceID == nil { sourceID = blockID }
                    order.append(id)
                }
                if let call = content.call {
                    calls[id] = call
                    statuses[id] = block.status
                }
                if let result = content.result { results[id] = result }
            }
        }
        endSegment()
        guard !segments.isEmpty else { return nil }
        let steps = order.map { id -> ExecutionStep in
            let call = calls[id]
            let result = results[id]
            let status: ExecutionStep.State
            if let result {
                status = result.state
            } else {
                switch statuses[id] {
                case "failed": status = .failed
                case "cancelled": status = .cancelled
                case _ where state == .completed || state == .failed: status = .unknown
                case "queued": status = .queued
                case "waitingForInput": status = .waiting
                default: status = .running
                }
            }
            let name = call?.name ?? result?.toolName ?? ""
            let output: String?
            if let result {
                output = result.needsStreamedOutput ? call?.streamedOutput : result.output
            } else {
                output = status == .failed ? nil : call?.progress
            }
            return ExecutionStep(id: id, tool: name, state: status, input: call?.input, output: output,
                                 durationMS: result?.durationMS, fileIDs: result?.fileIDs ?? [],
                                 exitCode: result?.exitCode, fileOffset: result?.fileOffset)
        }
        let allSummaries = segments.compactMap(\.summary)
        let publicReasoning = segments.compactMap(\.publicReasoning)
        return TurnExecution(turnID: turnID, state: state, steps: steps,
                             summary: allSummaries.isEmpty ? nil : allSummaries.joined(separator: "\n\n"),
                             hasReasoning: segments.contains(where: \.hasReasoning),
                             isThinking: segments.contains(where: \.isThinking),
                             publicReasoning: publicReasoning.isEmpty ? nil : publicReasoning.joined(separator: "\n\n"),
                             segments: segments)
    }
}

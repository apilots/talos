import TalosModels

extension TurnExecution {
    package var displaySummary: String? {
        guard let summary, summary.contains(where: { !$0.isWhitespace }) else { return nil }
        return summary
    }

    /// Parallel calls can finish out of order. Follow the latest call still in progress.
    package var liveStepID: String? {
        guard state == .running else { return nil }
        return steps.last { $0.state == .running }?.id
    }
}

extension ExecutionStep {
    package var targetLabel: String? {
        switch ExecutionGroup.Activity(tool: tool) {
        case .lookup, .search, .web: input
        default: fileLabel
        }
    }

    /// Distinguish repeated file operations without showing the entire workspace path.
    package var fileLabel: String? {
        guard ["read", "edit", "write"].contains(tool.lowercased()), let input,
              !input.contains(where: { $0.isNewline }), !input.hasSuffix("/"), !input.hasSuffix("\\") else { return nil }
        return input.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init)
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

// A disclosure inserts content below its button. Keep the reader's place even
// when the transcript normally follows new output at the bottom.
func disclose(_ change: () -> Void) {
    if #available(iOS 18, *) {
        withTransaction(\.scrollContentOffsetAdjustmentBehavior, .disabled, change)
    } else {
        change()
    }
}

package struct ExecutionView: View {
    let execution: TurnExecution
    @State private var expansion: Bool?
    @State private var reasoningOpen = false
    @State private var summaryOpen = false
    @State private var inspected: Set<String> = []
    private var expanded: Bool {
        expansion ?? (latest || !inspected.isEmpty || execution.state != .completed || execution.steps.contains { $0.state != .completed })
    }

    private let latest: Bool

    private let grouped: Bool

    package init(execution: TurnExecution, latest: Bool = false, grouped: Bool = false) {
        self.grouped = grouped
        self.latest = latest
        self.execution = execution
    }

    package var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let reasoning = execution.publicReasoning, !reasoning.isEmpty {
                Button { disclose { reasoningOpen.toggle() } } label: {
                    HStack(spacing: 7) {
                        thinkingStatus
                        Image(systemName: reasoningOpen ? "chevron.down" : "chevron.forward")
                            .font(.caption).foregroundStyle(TalosPalette.muted)
                    }
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .accessibilityIdentifier("execution.reasoning")
                .accessibilityValue(reasoningOpen ? Text("已展开") : Text("已折叠"))
                if reasoningOpen {
                    AssistantMarkdown(reasoning).equatable().font(.subheadline)
                        .padding(.leading, 23).padding(.bottom, 6)
                        .accessibilityIdentifier("execution.reasoning.content")
                }
            } else if execution.hasReasoning {
                thinkingStatus.frame(minHeight: 32)
            }
            if let summary = execution.displaySummary {
                Button { disclose { summaryOpen.toggle() } } label: {
                    HStack(spacing: 7) {
                        Text("执行摘要")
                        Image(systemName: summaryOpen ? "chevron.down" : "chevron.forward").font(.caption)
                    }
                    .font(.subheadline).foregroundStyle(TalosPalette.muted)
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .accessibilityIdentifier("execution.summary")
                .accessibilityValue(summaryOpen ? Text("已展开") : Text("已折叠"))
                if summaryOpen {
                    AssistantMarkdown(summary).equatable().font(.subheadline)
                        .padding(.leading, 23).padding(.bottom, 6)
                }
            }
            if !execution.steps.isEmpty {
                let groups = ExecutionGroup.rows(execution.steps, inspected: inspected)
                // A completed group already has its own disclosure.
                let needsHeader = !grouped && (execution.state != .completed || groups.count > 1)
                if needsHeader {
                    Button { disclose { expansion = !expanded } } label: {
                        HStack(spacing: 7) {
                            Image(systemName: execution.state == .running ? "waveform.path.ecg" : "clock")
                                .frame(width: 16).accessibilityHidden(true)
                            caption
                            Image(systemName: expanded ? "chevron.up" : "chevron.down").font(.caption)
                        }
                        .font(.subheadline).foregroundStyle(TalosPalette.muted)
                        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .accessibilityValue(expanded ? Text("已展开") : Text("已折叠"))
                }
                if expanded || !needsHeader {
                    let liveID = execution.liveStepID
                    ForEach(groups) { group in
                        if group.steps.count > 1 {
                            CompletedTools(group: group)
                        } else if let step = group.steps.first {
                            StepView(step: step, live: step.id == liveID,
                                     first: group.id == groups.first?.id, last: group.id == groups.last?.id,
                                     inspected: inspected.contains(step.id)) { open in
                                if open { inspected.insert(step.id) } else { inspected.remove(step.id) }
                            }
                        }
                    }
                    .padding(.leading, needsHeader ? 12 : 0)
                }
            } else if !grouped && execution.state != .completed && !execution.isThinking {
                caption.font(.subheadline).foregroundStyle(TalosPalette.muted)
            }
        }
        .buttonStyle(.plain)
        .privacySensitive()
    }

    private var thinkingStatus: some View {
        HStack(spacing: 7) {
            Image(systemName: "brain").frame(width: 16).accessibilityHidden(true)
            execution.isThinking ? Text("思考中") : Text("已思考")
        }
        .font(.subheadline)
        .foregroundStyle(execution.isThinking ? TalosPalette.blue : TalosPalette.muted)
    }

    private var caption: Text {
        return switch execution.state {
        case .running: Text("执行中")
        case .waiting: Text("等待输入")
        case .cancelling: Text("正在停止")
        case .completed: Text("执行完成")
        case .failed: Text("执行未完成")
        }
    }
}

private extension ExecutionGroup.Activity {
    func label(locale: Locale) -> String {
        switch self {
        case .commands: talosLocalized("运行了命令", locale: locale)
        case .read: talosLocalized("读取了文件", locale: locale)
        case .edit: talosLocalized("编辑了文件", locale: locale)
        case .search: talosLocalized("搜索了文件", locale: locale)
        case .web: talosLocalized("查阅了网页", locale: locale)
        case .lookup: talosLocalized("查找了工具", locale: locale)
        case .other: talosLocalized("其他工具", locale: locale)
        }
    }
}

private struct CompletedTools: View {
    @Environment(\.locale) private var locale
    let group: ExecutionGroup
    @State private var open = false
    @State private var limit = 64

    var body: some View {
        let activities = group.activities
        let labels = activities.map { $0.label(locale: locale) }
        let title = labels.isEmpty ? talosLocalized("工具详情", locale: locale)
            : labels.formatted(.list(type: .and).locale(locale))
        Button { disclose { open.toggle() } } label: {
            HStack(spacing: 7) {
                Image(systemName: activities == [.commands] ? "terminal" : "wrench")
                    .frame(width: 16).accessibilityHidden(true)
                Text(verbatim: title)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                Image(systemName: open ? "chevron.down" : "chevron.forward").font(.caption)
            }
            .font(.subheadline).foregroundStyle(TalosPalette.muted)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .accessibilityIdentifier("execution.completedTools")
        .accessibilityValue(open ? Text("已展开") : Text("已折叠"))
        if open {
            let visible = group.steps.suffix(limit)
            VStack(alignment: .leading, spacing: 0) {
                if visible.count < group.steps.count {
                    Button("显示更早的步骤") { disclose { limit += 64 } }
                        .font(.footnote).foregroundStyle(TalosPalette.blue).frame(minHeight: 44)
                }
                ForEach(visible) { step in
                    StepView(step: step, live: false, first: step.id == visible.first?.id,
                             last: step.id == visible.last?.id)
                }
            }.padding(.leading, 12)
        }
    }
}

private struct StepView: View {
    let step: ExecutionStep
    let live: Bool
    let first: Bool
    let last: Bool
    var inspected = false
    var inspect: ((Bool) -> Void)? = nil

    @State private var expansion: Bool?
    private var expanded: Bool { expansion ?? (inspected || live) }
    private var hasDetails: Bool { step.input != nil || step.output != nil || step.exitCode != nil }

    package var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if hasDetails {
                Button {
                    let next = !expanded
                    disclose {
                        expansion = next
                        inspect?(next)
                    }
                } label: { label }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("execution.step")
                    .accessibilityValue(expanded ? Text("已展开") : Text("已折叠"))
                if expanded {
                    ExecutionDetails(step: step)
                        .accessibilityElement(children: .contain)
                        .padding(.leading, 29).padding(.bottom, 8)
                }
            } else {
                label
            }
        }
        .buttonStyle(.plain)
        .privacySensitive()
        .background(alignment: .leading) {
            if !last {
                Rectangle().fill(TalosPalette.line).frame(width: 1).padding(.top, 22).padding(.leading, 8)
            }
            if !first {
                Rectangle().fill(TalosPalette.line).frame(width: 1, height: 22)
                    .padding(.leading, 8).frame(maxHeight: .infinity, alignment: .top)
            }
        }
    }

    private var label: some View {
        let title = presentation
        return HStack(spacing: 9) {
            Image(systemName: title.icon)
                .frame(width: 16).padding(.vertical, 6)
                .background(TalosPalette.base)
                .foregroundStyle(live ? TalosPalette.blue : TalosPalette.muted)
                .accessibilityHidden(true)
            title.text.padding(.leading, 4).layoutPriority(1)
            if let name = step.targetLabel {
                Text(verbatim: name).font(.footnote).foregroundStyle(TalosPalette.muted)
                    .lineLimit(1).truncationMode(.middle)
            }
            Spacer(minLength: 0)
            HStack(spacing: 4) {
                switch step.state {
                case .queued: Text("排队中")
                case .running: Text("执行中")
                case .waiting: Text("等待输入")
                case .completed: EmptyView()
                case .failed: Text("失败")
                case .cancelled: Text("已停止")
                case .unknown: Text("无结果")
                }
                if let duration = step.durationMS {
                    Text(verbatim: TurnActivity.format(duration) ?? "0ms")
                }
            }
            .font(.caption.monospacedDigit())
            .foregroundStyle(live ? TalosPalette.blue : TalosPalette.muted)
            if hasDetails {
                Image(systemName: expanded ? "chevron.down" : "chevron.right")
                    .foregroundStyle(TalosPalette.muted).font(.caption)
            }
        }
        .font(.subheadline)
        .foregroundStyle(live ? TalosPalette.blue : TalosPalette.dim)
        .multilineTextAlignment(.leading)
        .frame(minHeight: 44)
        .contentShape(Rectangle())
    }

    private var presentation: (text: Text, icon: String) {
        switch ExecutionGroup.Activity(tool: step.tool) {
        case .commands: (Text("运行命令"), "terminal")
        case .lookup: (Text("查找工具"), "magnifyingglass")
        case .read: (Text("读取文件"), "doc.text.magnifyingglass")
        case .edit: (step.tool.lowercased() == "write" ? Text("写入文件") : Text("修改文件"), "square.and.pencil")
        case .search: (Text("搜索文件"), "magnifyingglass")
        case .web: (Text("访问网页"), "globe")
        case .other where step.tool == "automation": (Text("自动化"), "clock.arrow.circlepath")
        case .other: (step.tool.isEmpty ? Text("工具调用") : Text(verbatim: step.tool), "wrench")
        }
    }
}
#endif

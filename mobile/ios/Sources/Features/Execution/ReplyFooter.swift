import Foundation
import TalosModels

/// A completed turn may have no visible items, including when all tools are child orchestration.
package enum TranscriptRow: Identifiable, Equatable {
    case item(TurnActivityRow)
    case standalone(String)

    package var id: String {
        switch self {
        case .item(let item): item.id
        case .standalone(let turn): "fork:" + turn
        }
    }

    package static func rows(_ items: [TurnActivityRow], snapshot: SessionSnapshot, canFork: Bool) -> [Self] {
        guard canFork else { return items.map(Self.item) }
        let groups = Dictionary(grouping: items, by: \.turnID)
        var emitted = Set<String>()
        var rows = [Self]()
        for turn in snapshot.completedTurnIDs where turn != snapshot.activeTurnID && emitted.insert(turn).inserted {
            let group = groups[turn] ?? []
            rows += group.map(Self.item)
            if !group.contains(where: {
                if case .item(.message(let message)) = $0 { return message.role == .assistant && message.isFinalAnswer }
                return false
            }) {
                rows.append(.standalone(turn))
            }
        }
        for item in items where !emitted.contains(item.turnID ?? "") { rows.append(.item(item)) }
        return rows
    }
}

package enum ReplyMetric: Equatable {
    case speed(String), total(String), rounds(Int), calls(Int), errors(Int)

    package static func items(_ metrics: TurnMetrics) -> [Self] {
        var items = [Self]()
        if let speed = metrics.tokensPerSecond {
            items.append(.speed(speed.formatted(.number.locale(Locale(identifier: "en_US_POSIX"))
                .grouping(.never).precision(.fractionLength(0...2)))))
        }
        if metrics.totalTokens > 0 {
            let total = metrics.totalTokens
            let compact = total >= 1_000_000 ? String(format: "%.1fm", Double(total) / 1_000_000)
                : total >= 1_000 ? String(format: "%.1fk", Double(total) / 1_000) : String(total)
            items.append(.total(compact))
        }
        if metrics.modelRounds > 0 { items.append(.rounds(metrics.modelRounds)) }
        if metrics.toolCalls > 0 || metrics.modelRounds > 0 { items.append(.calls(metrics.toolCalls)) }
        if metrics.toolErrors > 0 || metrics.modelRounds > 0 { items.append(.errors(metrics.toolErrors)) }
        return items
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

package struct ReplyFooter: View {
    private let message: SessionMessage
    private let team: Bool
    private let fork: ((String) async throws -> Void)?

    package init(message: SessionMessage, team: Bool = false, fork: ((String) async throws -> Void)? = nil) {
        self.message = message
        self.team = team
        self.fork = fork
    }

    package var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !team, message.isLastFinalAnswer, let metrics = message.metrics {
                ReplyMetricsView(items: ReplyMetric.items(metrics))
            }
            HStack(spacing: 0) {
                CodeCopyButton(code: message.text, copyLabel: "复制回答")
                    .accessibilityIdentifier("reply.copy")
                placeholder("hand.thumbsup", label: "赞，暂不可用", id: "reply.helpful")
                placeholder("hand.thumbsdown", label: "踩，暂不可用", id: "reply.unhelpful")
                if !team, message.isLastFinalAnswer, let turnID = message.turnID, let fork {
                    ForkAction(turnID: turnID, standalone: false, fork: fork)
                }
                if let date = message.completedAt {
                    Spacer(minLength: 8)
                    ViewThatFits(in: .horizontal) {
                        Text(date, format: .dateTime.month(.abbreviated).day().hour().minute()).fixedSize()
                        Text(date, format: .dateTime.hour().minute()).fixedSize()
                        Color.clear.frame(width: 0, height: 0)
                    }
                    .font(.caption.monospacedDigit())
                    .accessibilityIdentifier("reply.time")
                }
            }
            .padding(.leading, -12)
            .font(.footnote).foregroundStyle(TalosPalette.muted)
        }
        .buttonStyle(.plain)
    }

    private func placeholder(_ symbol: String, label: LocalizedStringKey, id: String) -> some View {
        Button {} label: {
            Image(systemName: symbol).frame(width: 44, height: 44)
        }
        .disabled(true)
        .buttonStyle(FeedbackPlaceholderStyle())
        .help(Text(label))
        .accessibilityLabel(Text(label))
        .accessibilityIdentifier(id)
    }
}

// A disabled system button otherwise dims an already muted symbol twice.
private struct FeedbackPlaceholderStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.foregroundStyle(TalosPalette.muted)
    }
}

struct ForkAction: View {
    let turnID: String
    let standalone: Bool
    let fork: (String) async throws -> Void
    @State private var pending = false
    @State private var failed = false

    var body: some View {
        Group {
            if standalone {
                branch
            } else {
                Menu {
                    branch
                } label: {
                    Group {
                        if pending { ProgressView().controlSize(.small) }
                        else { Image(systemName: "ellipsis") }
                    }
                    .frame(width: 44, height: 44).contentShape(Rectangle())
                }
                .accessibilityLabel(Text("更多回答操作"))
                .accessibilityIdentifier("reply.more")
            }
        }
        .disabled(pending)
        .alert("无法创建新会话。", isPresented: $failed) {
            Button("重试", action: start)
            Button("取消", role: .cancel) {}
        }
    }

    private var branch: some View {
        Button(action: start) {
            Group {
                if pending {
                    ProgressView().controlSize(.small)
                } else {
                    Label("分支为新会话", systemImage: "arrow.triangle.branch")
                }
            }
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .font(.footnote)
        .foregroundStyle(TalosPalette.muted)
        .accessibilityIdentifier("reply.fork")
    }

    private func start() {
        guard !pending else { return }
        pending = true
        Task {
            defer { pending = false }
            do { try await fork(turnID) }
            catch is CancellationError {}
            catch { failed = true }
        }
    }
}

private struct ReplyMetricsView: View {
    let items: [ReplyMetric]

    var body: some View {
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                Divider()
                ViewThatFits(in: .horizontal) {
                    ForEach((1...items.count).reversed(), id: \.self) { count in
                        HStack(spacing: 16) { values(count) }
                            .fixedSize()
                    }
                    Color.clear.frame(width: 0, height: 0)
                }
            }
            .padding(.top, 10)
            .font(.caption.monospacedDigit())
            .foregroundStyle(TalosPalette.muted)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("reply.metrics")
        }
    }

    private func values(_ count: Int) -> some View {
        // Keep nonzero errors visible even when the less important counts disappear.
        let visible = items.prefix(count)
        let preserveError = items.last?.hasError == true && count < items.count
        return ForEach(visible.indices, id: \.self) { index in
            let item = items[preserveError && index == count - 1 ? items.count - 1 : index]
            HStack(spacing: 4) {
                Image(systemName: item.symbol).accessibilityHidden(true)
                item.label
            }
            .foregroundStyle(item.hasError ? Color.red : TalosPalette.muted)
        }
    }
}

private extension ReplyMetric {
    var hasError: Bool {
        if case .errors(let count) = self { return count > 0 }
        return false
    }

    var symbol: String {
        switch self {
        case .speed: "gauge.with.dots.needle.67percent"
        case .total: "circle.circle"
        case .rounds: "repeat"
        case .calls: "wrench"
        case .errors: "exclamationmark.circle"
        }
    }

    var label: Text {
        switch self {
        case .speed(let value): Text(verbatim: "\(value) tokens/s")
        case .total(let value): Text(verbatim: "\(value) tokens")
        case .rounds(let count): count == 1 ? Text("1 轮") : Text("\(String(count)) 轮")
        case .calls(let count): count == 1 ? Text("1 次工具调用") : Text("\(String(count)) 次工具调用")
        case .errors(let count): count == 1 ? Text("1 次错误") : Text("\(String(count)) 次错误")
        }
    }
}
#endif

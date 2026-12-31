import Foundation
import TalosModels
import TalosUI

package struct TurnActivity: Identifiable, Equatable {
    package let turnID: String
    package let items: [TranscriptItem]
    package let outcome: TurnProcessTiming.Outcome
    let timing: TurnProcessTiming?
    package let live: Bool

    package func title(paused: Bool, now: Date, locale: Locale) -> String {
        let label: String.LocalizationValue
        if live && !paused {
            let elapsed = timing?.startedAt.map { now.timeIntervalSince($0) * 1_000 }
            let current = elapsed.flatMap { UInt64(exactly: max(0, $0.rounded())) }
            label = Self.format(current ?? timing?.durationMS).map { "执行中 · \($0)" } ?? "执行中"
        } else if live {
            label = duration.map { "已用时 · \($0)" } ?? "已用时"
        } else {
            switch outcome {
            case .worked: label = duration.map { "已执行 · \($0)" } ?? "已执行"
            case .failed: label = duration.map { "执行失败 · \($0)" } ?? "执行失败"
            case .interrupted: label = duration.map { "已中断 · \($0)" } ?? "已中断"
            case .stopped: label = duration.map { "已停止 · \($0)" } ?? "已停止"
            }
        }
        return talosLocalized(label, locale: locale)
    }

    package var duration: String? { Self.format(timing?.durationMS) }

    package var waitingItems: [TranscriptItem] {
        guard live else { return [] }
        return items.filter {
            guard case .execution(let execution) = $0 else { return false }
            return execution.steps.contains { $0.state == .waiting }
        }
    }

    // Keep the author label and scroll anchor attached to the first process item.
    package var id: String { items.first?.id ?? "interrupted:" + turnID }

    /// Match the compact duration used by the Web timeline header.
    static func format(_ durationMS: UInt64?) -> String? {
        guard let durationMS, durationMS > 0 else { return nil }
        if durationMS < 1_000 { return "\(durationMS)ms" }
        if durationMS < 10_000 {
            let tenths = (durationMS + 50) / 100
            return tenths % 10 == 0 ? "\(tenths / 10)s" : "\(tenths / 10).\(tenths % 10)s"
        }
        let seconds = durationMS / 1_000 + (durationMS % 1_000 >= 500 ? 1 : 0)
        if seconds < 60 { return "\(seconds)s" }
        let remainder = seconds % 60
        return "\(seconds / 60)m\(remainder < 10 ? "0" : "")\(remainder)s"
    }
}

package enum TurnActivityRow: Identifiable, Equatable {
    case item(TranscriptItem)
    case activity(TurnActivity)

    package var id: String {
        switch self {
        case .item(let item): item.id
        case .activity(let activity): activity.id
        }
    }

    package var turnID: String? {
        switch self {
        case .item(.message(let message)): message.turnID
        case .item(.execution(let execution)): execution.turnID
        case .activity(let activity): activity.turnID
        }
    }

    /// Keep steering, notices, failures and answers in their original positions.
    package static func rows(_ items: [TranscriptItem], snapshot: SessionSnapshot) -> [Self] {
        var turns = Set(snapshot.completedTurnIDs)
        if let active = snapshot.activeTurnID { turns.insert(active) }
        // A steer can split a turn. Its total belongs only to the last process header.
        var lastActivity: [String: Int] = [:]
        for (index, item) in items.enumerated() {
            if let turn = item.processTurn { lastActivity[turn] = index }
        }
        var result: [Self] = []
        var index = items.startIndex
        while index < items.endIndex {
            // Cancellation can arrive before the first reasoning or tool block.
            if case .message(let message) = items[index], message.role == .system,
               message.parts == [.turnFailed], let id = message.turnID, lastActivity[id] == nil,
               let timing = snapshot.processTimings[id], timing.outcome == .interrupted {
                result.append(.activity(TurnActivity(turnID: id, items: [], outcome: .interrupted,
                                                     timing: timing, live: false)))
                index += 1
                continue
            }
            guard let turn = items[index].processTurn, turns.contains(turn) else {
                result.append(.item(items[index]))
                index += 1
                continue
            }
            let start = index
            repeat { index += 1 } while index < items.endIndex && items[index].processTurn == turn
            let timing = lastActivity[turn] == index - 1 ? snapshot.processTimings[turn] : nil
            let group = items[start..<index]
            let failed = group.contains { item in
                if case .execution(let execution) = item { return execution.state == .failed }
                return false
            }
            result.append(.activity(TurnActivity(
                turnID: turn, items: Array(group), outcome: timing?.outcome ?? (failed ? .failed : .worked),
                timing: timing, live: snapshot.activeTurnID == turn && lastActivity[turn] == index - 1
            )))
        }
        return result
    }
}

private extension TranscriptItem {
    var processTurn: String? {
        switch self {
        case .execution(let execution): execution.turnID
        case .message(let message): message.role == .assistant && message.isCommentary ? message.turnID : nil
        }
    }
}

#if os(iOS)
import SwiftUI

package struct TurnActivityView<Content: View>: View {
    private let activity: TurnActivity
    private let content: (TranscriptItem) -> Content
    @Environment(\.locale) private var locale
    private let paused: Bool
    @State private var expansion: Bool?
    private var expanded: Bool { expansion ?? activity.live }

    package init(activity: TurnActivity, paused: Bool = false, @ViewBuilder content: @escaping (TranscriptItem) -> Content) {
        self.paused = paused
        self.activity = activity
        self.content = content
    }

    package var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            Button { disclose { expansion = !expanded } } label: {
                HStack(spacing: 6) {
                    title.monospacedDigit()
                    if !activity.items.isEmpty {
                        Image(systemName: expanded ? "chevron.up" : "chevron.down")
                            .font(.caption).accessibilityHidden(true)
                    }
                }
                .font(.footnote)
                .foregroundStyle(TalosPalette.muted)
                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(activity.items.isEmpty)
            .accessibilityIdentifier("execution.process")
            .accessibilityValue(expanded ? Text("已展开") : Text("已折叠"))
            let visible = expanded ? activity.items : activity.waitingItems
            if !visible.isEmpty {
                Divider()
                ForEach(visible, content: content)
            }
        }
        .onChange(of: activity.live) { expansion = nil }
    }

    @ViewBuilder private var title: some View {
        if activity.live && !paused && activity.timing?.startedAt != nil {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                Text(verbatim: activity.title(paused: false, now: context.date, locale: locale))
            }
        } else {
            Text(verbatim: activity.title(paused: paused, now: .now, locale: locale))
        }
    }
}
#endif

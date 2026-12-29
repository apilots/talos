#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

struct SessionListRow: View {
    enum Style { case compact, project, search }

    @Environment(\.locale) private var locale
    let session: SessionSummary
    let project: SessionProject?
    let style: Style
    let waiting: Bool
    var computer: String?

    var body: some View {
        if style == .compact { compactRow } else { detailedRow }
    }

    private var compactRow: some View {
        HStack(spacing: 10) {
            Text(verbatim: session.title.isEmpty ? project?.name ?? talosLocalized("普通会话", locale: locale) : session.title)
                .font(.body).lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            if waiting {
                Text("待确认").font(.caption).foregroundStyle(TalosPalette.gold)
            } else if session.hasActiveTurn {
                SessionActivityRing()
            } else if session.projectID != nil {
                Image(systemName: "folder").font(.footnote).foregroundStyle(TalosPalette.muted)
                    .accessibilityLabel(Text(verbatim: project?.name ?? talosLocalized("项目会话", locale: locale)))
            }
        }
        .frame(minHeight: 48)
        .accessibilityHint(Text(session.lastActivity.formatted(date: .long, time: .shortened)))
    }

    private var detailedRow: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: session.title.isEmpty ? project?.name ?? talosLocalized("普通会话", locale: locale) : session.title)
                    .font(.body.weight(.medium)).tracking(-0.2)
                    .foregroundStyle(TalosPalette.ink)
                    .lineLimit(1)
                if style != .project || waiting {
                    metadata
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(verbatim: activityTime(session.lastActivity))
                .font(.footnote.monospacedDigit()).foregroundStyle(TalosPalette.muted)
                .lineLimit(1).layoutPriority(1)
                .accessibilityLabel(Text(session.lastActivity.formatted(date: .long, time: .shortened)))
            if session.hasActiveTurn && !waiting {
                SessionActivityRing()
                    .alignmentGuide(.firstTextBaseline) { $0.height * 0.88 }
            } else {
                Image(systemName: "chevron.forward")
                    .font(.footnote.weight(.semibold)).foregroundStyle(.tertiary)
                    .accessibilityHidden(true)
            }
        }
        .frame(minHeight: style != .project ? 74 : 70)
    }

    private func activityTime(_ date: Date) -> String {
        let calendar = Calendar.current
        if calendar.isDateInToday(date) {
            return date.formatted(.verbatim(
                "\(hour: .twoDigits(clock: .twentyFourHour, hourCycle: .zeroBased)):\(minute: .twoDigits)",
                timeZone: .current, calendar: calendar
            ))
        }
        if calendar.isDateInYesterday(date) { return talosLocalized("昨天", locale: locale) }
        let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: date),
                                           to: calendar.startOfDay(for: .now)).day ?? 0
        if (2...6).contains(days) { return date.formatted(.dateTime.weekday(.abbreviated).locale(locale)) }
        return date.formatted(.dateTime.month(.defaultDigits).day().locale(locale))
    }

    private var metadata: some View {
        HStack(spacing: 6) {
            if waiting {
                Circle().fill(TalosPalette.gold).frame(width: 7, height: 7)
                Text("待确认").foregroundStyle(TalosPalette.gold)
                if style != .project { Text("·") }
            } else if style != .project {
                Image(systemName: project == nil ? "message" : "folder").accessibilityHidden(true)
            }
            if let computer {
                Text(verbatim: computer)
                Text("·")
            }
            if style != .project {
                Text(verbatim: project?.name ?? talosLocalized("普通会话", locale: locale))
            }
        }
        .font(.footnote).lineLimit(1).foregroundStyle(TalosPalette.muted)
        .frame(minHeight: 20)
    }
}

private struct SessionActivityRing: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var spinning = false

    var body: some View {
        Circle().trim(from: 0, to: 0.75)
            .stroke(style: StrokeStyle(lineWidth: 2, lineCap: .round))
            .frame(width: 15, height: 15)
            .foregroundStyle(TalosPalette.muted)
            .accessibilityLabel("运行中")
            .rotationEffect(.degrees(spinning ? 405 : 45))
            .animation(reduceMotion ? nil : .linear(duration: 1.6).repeatForever(autoreverses: false), value: spinning)
            .onAppear { spinning = !reduceMotion }
            .onChange(of: reduceMotion) { _, reduced in spinning = !reduced }
    }
}
#endif

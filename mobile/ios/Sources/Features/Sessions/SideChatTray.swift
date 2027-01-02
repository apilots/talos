#if os(iOS)
import SwiftUI
import TalosUI
import TalosModels

struct SideChatTray: View {
    let store: ConversationStore
    let dock: ActivityDock

    private var sides: SideChats { store.sides }

    var body: some View {
        let showing = dock.binding(for: .sides)
        let rows = sides.sorted
        if let first = rows.first {
            Button { showing.wrappedValue.toggle() } label: {
                HStack(spacing: 6) {
                    indicator(first, pill: true)
                    Text(sides.priority(first) == 1 ? "新回复" : "侧聊")
                }
                .font(.footnote.weight(.medium)).lineLimit(1).fixedSize()
                .foregroundStyle(showing.wrappedValue ? TalosPalette.base : TalosPalette.dim)
                .padding(.horizontal, 12).frame(minHeight: 34)
                .background(showing.wrappedValue ? TalosPalette.ink : TalosPalette.panel, in: Capsule())
                .overlay(Capsule().stroke(showing.wrappedValue ? Color.clear : TalosPalette.line))
                .frame(minHeight: 44).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("session.sides")
            .accessibilityAddTraits(showing.wrappedValue ? .isSelected : [])
            .activityPopover(showing: showing) {
                ActivityPanel(close: { dock.dismiss(.sides) }) {
                    ForEach(rows) { row in
                        Button {
                            dock.dismiss(.sides)
                            store.openSide(row)
                        } label: {
                            HStack(spacing: 10) {
                                indicator(row, pill: false).frame(width: 18)
                                Text(verbatim: row.title.isEmpty ? talosLocalized("侧聊") : row.title)
                                    .font(.subheadline.weight(.medium)).lineLimit(1)
                            }
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            .contentShape(Rectangle())
                        }
                        .accessibilityIdentifier("session.side.row")
                    }
                }
            }
            .onDisappear { dock.dismiss(.sides) }
        }
    }

    @ViewBuilder private func indicator(_ row: SideChat, pill: Bool) -> some View {
        switch sides.priority(row) {
        case 0:
            Image(systemName: "exclamationmark.circle.fill").foregroundStyle(TalosPalette.gold)
                .accessibilityLabel("等待输入")
        case 1:
            Circle().fill(TalosPalette.blue).frame(width: 8, height: 8).accessibilityLabel("新回复").accessibilityHidden(pill)
        case 2:
            ProgressView().controlSize(.mini)
                .tint(pill && dock.selected == .sides ? TalosPalette.base : TalosPalette.dim)
                .accessibilityLabel("运行中")
        default:
            if !pill { Circle().fill(TalosPalette.muted.opacity(0.4)).frame(width: 7, height: 7) }
        }
    }
}
#endif

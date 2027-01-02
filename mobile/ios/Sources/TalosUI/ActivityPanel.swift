#if os(iOS)
import SwiftUI

package struct ActivityPill: View {
    let title: LocalizedStringKey
    let icon: Image
    @Binding var showing: Bool

    package init(_ title: LocalizedStringKey, symbol: String, showing: Binding<Bool>) {
        self.title = title
        self.icon = Image(systemName: symbol)
        _showing = showing
    }

    package init(subagents title: LocalizedStringKey, showing: Binding<Bool>) {
        self.title = title
        icon = SessionIcons.subagents
        _showing = showing
    }

    package var body: some View {
        Button { showing.toggle() } label: {
            ActivityPillLabel(title, symbol: icon, selected: showing)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(showing ? .isSelected : [])
    }
}

/// Shared appearance for compact activity actions in the composer.
package struct ActivityPillLabel: View {
    let title: LocalizedStringKey
    let symbol: Image
    let selected: Bool
    let iconColor: Color?
    let textColor: Color?

    package init(_ title: LocalizedStringKey, symbol: Image, selected: Bool = false,
                 iconColor: Color? = nil, textColor: Color? = nil) {
        self.title = title
        self.symbol = symbol
        self.selected = selected
        self.iconColor = iconColor
        self.textColor = textColor
    }

    package var body: some View {
        HStack(spacing: 6) {
            symbol.font(.callout).foregroundStyle(iconColor ?? (selected ? TalosPalette.base : TalosPalette.dim))
                .accessibilityHidden(true)
            Text(title).font(.footnote.weight(.medium)).lineLimit(1).fixedSize()
                .foregroundStyle(textColor ?? (selected ? TalosPalette.base : TalosPalette.dim))
        }
        .foregroundStyle(selected ? TalosPalette.base : TalosPalette.dim)
        .padding(.horizontal, 12).frame(minHeight: 34)
        .background(selected ? TalosPalette.ink : TalosPalette.panel, in: Capsule())
        .overlay(Capsule().stroke(selected ? Color.clear : TalosPalette.line))
        .frame(minHeight: 44).contentShape(Rectangle())
    }
}

package struct ActivityGlyph: View {
    let symbol: String
    let color: Color
    let size: CGFloat

    package init(_ symbol: String, color: Color = TalosPalette.blue, size: CGFloat = 34) {
        self.symbol = symbol
        self.color = color
        self.size = size
    }

    package var body: some View {
        Image(systemName: symbol).font(.system(size: size * 0.5))
            .foregroundStyle(color).frame(width: size, height: size)
            .background(color.opacity(0.11), in: RoundedRectangle(cornerRadius: size / 3))
            .accessibilityHidden(true)
    }
}

private enum ActivitySheetKey: EnvironmentKey {
    static let defaultValue = false
}

extension EnvironmentValues {
    package var activitySheet: Bool {
        get { self[ActivitySheetKey.self] }
        set { self[ActivitySheetKey.self] = newValue }
    }
}

package struct ActivityPanel<Content: View>: View {
    @Environment(\.activitySheet) private var sheet
    let title: Text?
    let back: (() -> Void)?
    let close: () -> Void
    let content: Content
    @State private var height: CGFloat = 300

    package init(title: Text? = nil, back: (() -> Void)? = nil, close: @escaping () -> Void,
                 @ViewBuilder content: () -> Content) {
        self.title = title
        self.back = back
        self.close = close
        self.content = content()
    }

    package var body: some View {
        VStack(spacing: 0) {
            if let title {
                HStack(spacing: 0) {
                    if let back {
                        Button(action: back) {
                            Image(systemName: "chevron.backward").font(.title3).frame(width: 44, height: 44)
                        }
                        .accessibilityLabel("返回").accessibilityIdentifier("activity.panel.back")
                        .padding(.leading, -12)
                    }
                    title.font(.callout.weight(.semibold)).lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading).accessibilityAddTraits(.isHeader)
                    Button(action: close) {
                        Image(systemName: "xmark").foregroundStyle(TalosPalette.muted).frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("关闭").padding(.trailing, -10)
                }
                .frame(minHeight: 48)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) { content }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background {
                        GeometryReader { proxy in
                            Color.clear.onChange(of: proxy.size.height, initial: true) { _, value in height = value }
                        }
                    }
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(idealHeight: min(height, 420), maxHeight: sheet ? .infinity : min(height, 420))
        }
        .buttonStyle(.plain)
        .foregroundStyle(TalosPalette.ink)
        .padding(.horizontal, 16).padding(.bottom, title == nil ? 8 : 14)
        .padding(.top, title == nil ? 8 : 0)
        .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 24))
        .overlay { if !sheet { RoundedRectangle(cornerRadius: 24).strokeBorder(TalosPalette.line) } }
        .padding(.top, sheet ? 14 : 0)
        .accessibilityAction(.escape, close)
    }
}

/// Only one activity owns the floating surface. Its anchor stays in the composer row.
@MainActor @Observable
package final class ActivityDock {
    package enum Kind { case children, sides, goal, loop, swarm, automation, queue }
    package var selected: Kind? {
        didSet { if selected != .swarm { swarmBoardTaskID = nil } }
    }
    package var swarmBoardTaskID: String?
    package init() {}

    package func binding(for kind: Kind) -> Binding<Bool> {
        Binding(get: { self.selected == kind }, set: { visible in
            if visible { self.selected = kind } else { self.dismiss(kind) }
        })
    }

    package func dismiss(_ kind: Kind) {
        if selected == kind { selected = nil }
    }
}

private struct FloatingActivity: PreferenceKey {
    struct Presentation {
        let anchor: Anchor<CGRect>
        let content: AnyView
        let close: () -> Void
    }

    static var defaultValue: Presentation? { nil }
    static func reduce(value: inout Presentation?, nextValue: () -> Presentation?) {
        if let next = nextValue() { value = next }
    }
}

extension View {
    package func activityPopover<Panel: View>(showing: Binding<Bool>,
                                              @ViewBuilder panel: @escaping () -> Panel) -> some View {
        let content = showing.wrappedValue ? AnyView(panel()) : nil
        return anchorPreference(key: FloatingActivity.self, value: .bounds) { anchor in
            content.map { view in
                FloatingActivity.Presentation(anchor: anchor, content: view) { showing.wrappedValue = false }
            }
        }
    }

    package func activitySurface() -> some View {
        overlayPreferenceValue(FloatingActivity.self) { activity in
            if let activity {
                GeometryReader { proxy in
                    let bottom = max(0, proxy[activity.anchor].minY - 6)
                    ZStack(alignment: .bottom) {
                        Color.clear.contentShape(Rectangle()).onTapGesture(perform: activity.close)
                            .accessibilityHidden(true)
                        activity.content
                            .frame(maxWidth: 440)
                            .padding(.horizontal, 16)
                            .padding(.top, 8)
                            .shadow(color: .black.opacity(0.17), radius: 18, y: 6)
                    }
                    .frame(width: proxy.size.width, height: bottom, alignment: .bottom)
                }
            }
        }
    }
}
#endif

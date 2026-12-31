#if os(iOS)
import SwiftUI
import TalosUI

public extension View {
    func talosAppearance() -> some View { modifier(AppearancePreference()) }
}

private struct AppearancePreference: ViewModifier {
    @AppStorage(PhoneAppearance.storageKey) private var appearance = PhoneAppearance.system

    func body(content: Content) -> some View {
        content.preferredColorScheme(appearance.scheme)
    }
}

enum PhoneAppearance: String, CaseIterable {
    case light, dark, system

    static let storageKey = "talos.appearance"

    var scheme: ColorScheme? {
        switch self {
        case .light: .light
        case .dark: .dark
        case .system: nil
        }
    }

    var title: LocalizedStringKey {
        switch self {
        case .light: "浅色"
        case .dark: "深色"
        case .system: "跟随系统"
        }
    }
}

public struct AppearanceSettingsView: View {
    @AppStorage(PhoneAppearance.storageKey) private var appearance = PhoneAppearance.system
    @Environment(\.dynamicTypeSize) private var size

    public init() {}

    public var body: some View {
        ScrollView {
            let layout = size.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 16))
                : AnyLayout(HStackLayout(alignment: .top, spacing: 14))
            layout {
                ForEach(PhoneAppearance.allCases, id: \.self) { option in
                    Button {
                        appearance = option
                    } label: {
                        VStack(spacing: 12) {
                            preview(option)
                            Text(option.title).font(.subheadline)
                                .foregroundStyle(appearance == option ? TalosPalette.ink : TalosPalette.muted)
                        }
                        .contentShape(Rectangle())
                    }
                    .accessibilityAddTraits(appearance == option ? .isSelected : [])
                    .accessibilityIdentifier("settings.appearance.\(option.rawValue)")
                }
            }
            .padding(22)
        }
        .buttonStyle(.plain)
        .background(TalosPalette.base)
        .navigationTitle("外观")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func preview(_ option: PhoneAppearance) -> some View {
        let shape = RoundedRectangle(cornerRadius: 15)
        return HStack(spacing: 0) {
            if option != .dark { Color(white: 0.96) }
            if option != .light { Color(white: 0.035) }
        }
        .frame(height: 109)
        .clipShape(shape)
        .overlay {
            GeometryReader { proxy in
                VStack(alignment: .leading, spacing: 8) {
                    Capsule().fill(.gray.opacity(0.4)).frame(width: proxy.size.width * 0.7)
                    Capsule().fill(Color(red: 0.35, green: 0.52, blue: 0.73))
                        .frame(width: proxy.size.width * 0.7)
                        .frame(maxWidth: .infinity, alignment: .trailing)
                    Capsule().fill(.gray.opacity(0.4)).frame(width: proxy.size.width * 0.48)
                }
                .frame(height: 58)
            }
            .padding(.horizontal, 10).padding(.top, 20)
        }
        .overlay(shape.stroke(TalosPalette.line))
        .overlay {
            if appearance == option {
                shape.stroke(TalosPalette.blue, lineWidth: 2).padding(-3)
            }
        }
        .accessibilityHidden(true)
    }
}
#endif

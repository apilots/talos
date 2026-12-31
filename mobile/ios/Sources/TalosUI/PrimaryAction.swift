#if os(iOS)
import SwiftUI

package struct PrimaryAction: ButtonStyle {
    package init() {}
    package func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.callout.weight(.semibold))
            .frame(maxWidth: .infinity, minHeight: 53)
            .foregroundStyle(TalosPalette.base)
            .background(TalosPalette.ink, in: Capsule())
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}
#endif

#if os(iOS)
import SwiftUI

/// Adaptive colors from the approved Talos Mobile V8 screens.
package enum TalosPalette {
    package static let base = adaptive(0x090a0c, 0xffffff)
    package static let ink = adaptive(0xf1f1f3, 0x15171b)
    package static let muted = adaptive(0x999ba4, 0x696d76)
    package static let dim = adaptive(0xc6c7cd, 0x404552)
    package static let panel = adaptive(0x16171b, 0xf8f9fb)
    package static let line = adaptive(0x292a30, 0xe6e8ed)
    package static let light = adaptive(0x202125, 0xeef0f4)
    package static let raised = adaptive(0x33343a, 0xffffff)
    package static let blue = adaptive(0x86b6ff, 0x175dc9)
    package static let gold = adaptive(0xf4b96d, 0x985900)
    package static let green = adaptive(0x51c78e, 0x178658)
    package static let mint = adaptive(0x90dfcd, 0x117b70)
    package static let chartMuted = adaptive(0x38615d, 0xa4d1c9)
    package static let bubble = adaptive(0x203c5f, 0xdbeaff)
    package static let bubbleText = adaptive(0xeff6ff, 0x122a4a)

    private static func adaptive(_ dark: Int, _ light: Int) -> Color {
        Color(uiColor: UIColor { traits in
            let rgb = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                           blue: CGFloat(rgb & 255) / 255, alpha: 1)
        })
    }
}
#endif

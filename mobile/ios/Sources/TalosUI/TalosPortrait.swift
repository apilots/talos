#if os(iOS)
import SwiftUI

package struct TalosPortrait: View {
    private let size: CGFloat
    private let radius: CGFloat

    package init(size: CGFloat, cornerRadius: CGFloat? = nil) {
        self.size = size
        radius = cornerRadius ?? size / 2
    }

    package var body: some View {
        Image("TalosPortrait").resizable().scaledToFill()
            .frame(width: size, height: size)
            .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
            .accessibilityHidden(true)
    }
}

package struct ProviderIcon: View {
    let id: String
    let size: CGFloat

    package init(id: String, size: CGFloat) {
        self.id = id
        self.size = size
    }

    // Raster exports of the Web Agent Provider SVGs, including their dark variants.
    var artwork: String? {
        switch id {
        case "codex": "ProviderCodex"
        case "antigravity": "ProviderAntigravity"
        case "claude": "ProviderClaude"
        case "pi": "ProviderPi"
        default: nil
        }
    }

    package var body: some View {
        if id == "kernel" {
            TalosPortrait(size: size)
        } else {
            (artwork.map { Image($0).renderingMode(.original) } ?? Image(systemName: "terminal"))
                .resizable().scaledToFit().frame(width: size, height: size)
                .accessibilityHidden(true)
        }
    }
}
#endif

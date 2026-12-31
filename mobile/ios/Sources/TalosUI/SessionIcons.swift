#if os(iOS)
import SwiftUI
import UIKit

/// Shared by session menus, activity pills and composer controls.
package enum SessionIcons {
    package static let newChat = "square.and.pencil"
    package static let swarm = "circle.hexagongrid"
    package static let goal = "target"
    package static let loop = "repeat"
    package static let queue = "text.append"

    // Native menus need an Image. Use one template for menu tint and both pill states.
    @MainActor package static let subagents = Image(uiImage: robot).renderingMode(.template)

    // UIKit menus can display the underlying bitmap without SwiftUI's foreground style.
    @MainActor package static func subagentMenuIcon(for scheme: ColorScheme) -> Image {
        Image(uiImage: robot.withTintColor(scheme == .dark ? .white : .black, renderingMode: .alwaysTemplate))
    }

    @MainActor private static let robot: UIImage = {
        var path = Path()
        path.addRoundedRect(in: CGRect(x: 3, y: 7.5, width: 18, height: 14),
                            cornerSize: CGSize(width: 5, height: 5))
        path.addEllipse(in: CGRect(x: 10, y: 1, width: 4, height: 4))
        for (x, top, bottom): (CGFloat, CGFloat, CGFloat) in [
            (12, 5, 7.5), (0.9, 13, 16), (23.1, 13, 16), (9, 13.2, 15.9), (15, 13.2, 15.9)
        ] {
            path.move(to: CGPoint(x: x, y: top))
            path.addLine(to: CGPoint(x: x, y: bottom))
        }
        let size = CGSize(width: 19, height: 19)
        return UIGraphicsImageRenderer(size: size).image { renderer in
            let context = renderer.cgContext
            context.scaleBy(x: size.width / 24, y: size.height / 24)
            context.setLineWidth(1.55 * 24 / size.width)
            context.setLineCap(.round)
            context.addPath(path.cgPath)
            context.strokePath()
        }.withRenderingMode(.alwaysTemplate)
    }()
}
#endif

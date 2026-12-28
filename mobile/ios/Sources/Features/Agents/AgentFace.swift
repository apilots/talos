#if os(iOS)
import SwiftUI

/// V8 avatar geometry and lighting in the prototype's 48-point coordinate system.
enum AgentFace {
    case circle, cloud, arch, star, tile, hexagon, kite, pebble, frame, wedge

    private var colors: [Int] {
        switch self {
        case .circle, .kite: [0x9ee6ff, 0x478dff, 0x175af3, 0x1744bf]
        case .cloud, .wedge: [0xffe8a7, 0xffae42, 0xff8023, 0xd95315]
        case .arch, .pebble: [0xb9ffdb, 0x33d3af, 0x04ae99, 0x047977]
        case .star: [0xebd5ff, 0xb28aff, 0x8555ec, 0x6637bf]
        case .tile, .frame: [0xffd2cc, 0xff848f, 0xf35264, 0xc72e50]
        case .hexagon: [0xc2d1e5, 0x536176, 0x2d384e, 0x192032]
        }
    }

    private var outline: Path {
        var path = Path()
        switch self {
        case .circle:
            path.addEllipse(in: CGRect(x: 4, y: 4, width: 40, height: 40))
        case .cloud:
            path.move(to: CGPoint(x: 24, y: 9))
            path.addCurve(to: CGPoint(x: 39, y: 26), control1: CGPoint(x: 39, y: -2), control2: CGPoint(x: 51, y: 17))
            path.addCurve(to: CGPoint(x: 18, y: 39), control1: CGPoint(x: 47, y: 41), control2: CGPoint(x: 26, y: 51))
            path.addCurve(to: CGPoint(x: 11, y: 17), control1: CGPoint(x: 1, y: 43), control2: CGPoint(x: -4, y: 20))
            path.addCurve(to: CGPoint(x: 24, y: 9), control1: CGPoint(x: 9, y: 6), control2: CGPoint(x: 18, y: 3))
        case .arch:
            path.addArc(center: CGPoint(x: 24, y: 25), radius: 19, startAngle: .degrees(180),
                        endAngle: .degrees(360), clockwise: false)
            path.addLine(to: CGPoint(x: 43, y: 37))
            path.addQuadCurve(to: CGPoint(x: 37, y: 43), control: CGPoint(x: 43, y: 43))
            path.addLine(to: CGPoint(x: 11, y: 43))
            path.addQuadCurve(to: CGPoint(x: 5, y: 37), control: CGPoint(x: 5, y: 43))
        case .star:
            path.move(to: CGPoint(x: 24, y: 4))
            path.addCurve(to: CGPoint(x: 36, y: 15), control1: CGPoint(x: 31, y: 4), control2: CGPoint(x: 31, y: 13))
            path.addCurve(to: CGPoint(x: 46, y: 23), control1: CGPoint(x: 41, y: 17), control2: CGPoint(x: 46, y: 16))
            path.addCurve(to: CGPoint(x: 35, y: 36), control1: CGPoint(x: 46, y: 30), control2: CGPoint(x: 38, y: 31))
            path.addCurve(to: CGPoint(x: 24, y: 46), control1: CGPoint(x: 32, y: 41), control2: CGPoint(x: 31, y: 46))
            path.addCurve(to: CGPoint(x: 11, y: 35), control1: CGPoint(x: 17, y: 46), control2: CGPoint(x: 16, y: 38))
            path.addCurve(to: CGPoint(x: 2, y: 24), control1: CGPoint(x: 6, y: 32), control2: CGPoint(x: 2, y: 31))
            path.addCurve(to: CGPoint(x: 13, y: 11), control1: CGPoint(x: 2, y: 17), control2: CGPoint(x: 10, y: 16))
            path.addCurve(to: CGPoint(x: 24, y: 4), control1: CGPoint(x: 16, y: 6), control2: CGPoint(x: 17, y: 4))
        case .tile:
            path.addRoundedRect(in: CGRect(x: 6, y: 5, width: 36, height: 38),
                                cornerSize: CGSize(width: 12, height: 12))
        case .frame:
            path.addRoundedRect(in: CGRect(x: 5, y: 5, width: 38, height: 38),
                                cornerSize: CGSize(width: 8, height: 8))
        case .kite:
            path.addRoundedRect(in: CGRect(x: 8, y: 8, width: 32, height: 32),
                                cornerSize: CGSize(width: 5, height: 5))
            path = path.applying(CGAffineTransform(translationX: 24, y: 24).rotated(by: .pi / 4)
                .translatedBy(x: -24, y: -24))
        case .pebble:
            path.move(to: CGPoint(x: 23, y: 3))
            path.addCurve(to: CGPoint(x: 44, y: 28), control1: CGPoint(x: 39, y: 1), control2: CGPoint(x: 47, y: 13))
            path.addCurve(to: CGPoint(x: 15, y: 42), control1: CGPoint(x: 41, y: 43), control2: CGPoint(x: 28, y: 48))
            path.addCurve(to: CGPoint(x: 5, y: 15), control1: CGPoint(x: 2, y: 36), control2: CGPoint(x: 0, y: 26))
            path.addCurve(to: CGPoint(x: 23, y: 3), control1: CGPoint(x: 10, y: 4), control2: CGPoint(x: 14, y: 4))
        case .wedge:
            path.move(to: CGPoint(x: 18, y: 5))
            path.addQuadCurve(to: CGPoint(x: 29, y: 7), control: CGPoint(x: 24, y: 1))
            path.addLine(to: CGPoint(x: 44, y: 31))
            path.addQuadCurve(to: CGPoint(x: 39, y: 41), control: CGPoint(x: 48, y: 39))
            path.addLine(to: CGPoint(x: 12, y: 44))
            path.addQuadCurve(to: CGPoint(x: 4, y: 36), control: CGPoint(x: 3, y: 45))
            path.addLine(to: CGPoint(x: 9, y: 13))
            path.addQuadCurve(to: CGPoint(x: 18, y: 5), control: CGPoint(x: 11, y: 6))
        case .hexagon:
            path.addLines([CGPoint(x: 15, y: 5), CGPoint(x: 33, y: 5), CGPoint(x: 46, y: 24),
                           CGPoint(x: 33, y: 43), CGPoint(x: 15, y: 43), CGPoint(x: 2, y: 24)])
        }
        path.closeSubpath()
        return path
    }

    func icon(_ size: CGFloat, tint: AgentFace? = nil) -> some View {
        let palette = (tint ?? self).colors.map { rgb in
            Color(red: Double(rgb >> 16) / 255, green: Double((rgb >> 8) & 255) / 255, blue: Double(rgb & 255) / 255)
        }
        return Canvas { context, _ in
            context.scaleBy(x: size / 48, y: size / 48)
            let shape = outline
            context.fill(shape.offsetBy(dx: 0.4, dy: 1.5), with: .color(palette[3]))
            context.fill(shape, with: .radialGradient(Gradient(stops: [
                .init(color: palette[0], location: 0), .init(color: palette[1], location: 0.43),
                .init(color: palette[2], location: 0.85), .init(color: palette[1], location: 1)
            ]), center: CGPoint(x: 16, y: 10), startRadius: 0, endRadius: 35))
            context.stroke(shape, with: .linearGradient(Gradient(colors: [
                .white.opacity(0.8), .clear, palette[3].opacity(0.45)
            ]), startPoint: CGPoint(x: 24, y: 4), endPoint: CGPoint(x: 24, y: 44)), lineWidth: 0.9)
            for x: CGFloat in [19, 29] {
                let eye = CGRect(x: x - 2.3, y: 17.2, width: 4.6, height: 12.2)
                context.fill(Path(roundedRect: eye.offsetBy(dx: 0, dy: 1), cornerRadius: 2.3),
                             with: .color(palette[3].opacity(0.25)))
                context.fill(Path(roundedRect: eye, cornerRadius: 2.3), with: .color(.white))
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}
#endif

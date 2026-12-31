#if os(iOS)
import SwiftUI

struct AvatarTap: Equatable {
    let date = Date.now
    let repeated: Bool
}

struct AvatarCanvas: View {
    let sprite: AvatarSprite
    let track: String
    let animate: Bool
    let idleLift: Double
    @State private var tiles: AvatarTiles?
    let tap: AvatarTap?
    @State private var playback = AvatarPlayback(track: "idle", at: .now)
    @State private var visible = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var phase

    private var initialPlayback: AvatarPlayback {
        let offset = track == "idle" ? Double.random(in: 0..<8) : 0
        return AvatarPlayback(track: track, at: Date.now.addingTimeInterval(-offset), idleLift: idleLift)
    }

    var body: some View {
        Group {
            if let tiles {
                if animate && visible && !reduceMotion && phase == .active &&
                    !track.hasPrefix("face-") && track != "offline" && track != "paused" {
                    TimelineView(.animation(minimumInterval: 1.0 / 15)) { time in
                        artwork(tiles, frame: playback.frame(at: time.date))
                    }
                } else {
                    artwork(tiles, frame: AvatarMotion.shared.frame(track: track, elapsed: 0))
                }
            } else { Color.clear }
        }
        .task(id: sprite) {
            let result = await AvatarArtwork.shared.tiles(for: sprite)
            guard !Task.isCancelled else { return }
            if tiles == nil { playback = initialPlayback }
            tiles = result
        }
        .onAppear { visible = true; playback = initialPlayback }
        .onDisappear { visible = false }
        .onChange(of: track) { playback.change(to: track, at: .now) }
        .onChange(of: tap) {
            if let tap, !reduceMotion, phase == .active { playback.tap(at: tap.date, doubleTap: tap.repeated) }
        }
    }

    private func artwork(_ tiles: AvatarTiles, frame: [Double]?) -> some View {
        Canvas { context, size in
            guard let frame, frame.count >= 21 else { return }
            let index = sprite.cell == nil ? Int(frame[5]) : 0
            guard tiles.images.indices.contains(index) else { return }
            context.scaleBy(x: size.width / 100, y: size.height / 100)
            var body = context
            body.translateBy(x: 50 + frame[0], y: 50 + frame[1])
            body.rotate(by: .radians(frame[2]))
            body.scaleBy(x: frame[3], y: frame[4])
            body.draw(Image(decorative: tiles.images[index], scale: 1),
                      in: CGRect(x: -50, y: -50, width: 100, height: 100))
            if sprite.cell != nil {
                let color = Color(avatarHex: sprite.ink)
                for i in [7, 14] {
                    var eye = Path()
                    eye.move(to: CGPoint(x: frame[i+1], y: frame[i+2]))
                    eye.addQuadCurve(to: CGPoint(x: frame[i+5], y: frame[i+6]),
                                     control: CGPoint(x: frame[i+3], y: frame[i+4]))
                    body.stroke(eye, with: .color(color), style: StrokeStyle(lineWidth: frame[i], lineCap: .round))
                }
                if track == "completed" {
                    var smile = Path()
                    smile.move(to: CGPoint(x: -5, y: 5))
                    smile.addQuadCurve(to: CGPoint(x: 5, y: 5), control: CGPoint(x: 0, y: 11))
                    body.stroke(smile, with: .color(color), style: StrokeStyle(lineWidth: 2.7, lineCap: .round))
                }
            }
            if frame[6] > 0 {
                for point in [CGPoint(x: 14, y: 33), CGPoint(x: 86, y: 25)] {
                    var star = context
                    star.translateBy(x: point.x, y: point.y)
                    star.scaleBy(x: frame[6], y: frame[6])
                    var path = Path()
                    path.move(to: CGPoint(x: 0, y: -10))
                    for to in [CGPoint(x: 8, y: 0), CGPoint(x: 0, y: 10), CGPoint(x: -8, y: 0), CGPoint(x: 0, y: -10)] {
                        path.addQuadCurve(to: to, control: .zero)
                    }
                    star.fill(path, with: .color(.yellow))
                }
            }
        }
    }
}

extension Color {
    init(avatarHex hex: String) {
        let rgb = Int(hex.dropFirst(), radix: 16) ?? 0
        self.init(red: Double(rgb >> 16) / 255, green: Double(rgb >> 8 & 255) / 255, blue: Double(rgb & 255) / 255)
    }
}
#endif

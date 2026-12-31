import AvatarAssets
import Foundation
import ImageIO

struct AvatarMotion: Decodable {
    let shapes, colors, characters, materials, faces, gestures, states, ink: [String]
    struct Featured: Decodable {
        let shape, color, material: String
    }

    let palette: [String]
    let featured: [Featured]
    let durations: [String: Double]
    let tracks: [String: [[Double]]]

    static let shared: Self = {
        guard let url = AvatarAssets.url("manifest", extension: "json"),
              let data = try? Data(contentsOf: url, options: .mappedIfSafe),
              let motion = try? JSONDecoder().decode(Self.self, from: data) else {
            return Self(shapes: [], colors: [], characters: [], materials: [], faces: [], gestures: [],
                        states: [], ink: [], palette: [], featured: [], durations: [:], tracks: [:])
        }
        return motion
    }()

    func frame(track: String, elapsed: TimeInterval) -> [Double]? {
        guard let frames = tracks[track], !frames.isEmpty else { return nil }
        let index = max(0, Int(elapsed * 15))
        if index < frames.count { return frames[index] }
        if track.hasPrefix("gesture-") { return frame(track: "idle", elapsed: elapsed - Double(frames.count) / 15) }
        let loop = min(frames.count, 90)
        return frames[frames.count - loop + (index - frames.count) % loop]
    }
}

struct AvatarSprite: Hashable {
    let name: String
    let cell: Int?
    let ink: String
    let pixels: Int

    init(shape: String, color: String, material: String?, pixels: Int) {
        let options = AvatarMotion.shared
        self.pixels = pixels
        if options.characters.contains(shape) {
            name = shape
            cell = nil
            ink = ""
        } else {
            let finish = options.materials.firstIndex(of: material ?? "flat") ?? 0
            let index = options.colors.firstIndex(of: color) ?? 0
            name = (options.shapes.contains(shape) ? shape : "orbit") + "-" + (options.materials.isEmpty ? "flat" : options.materials[finish])
            cell = index
            let offset = finish * options.colors.count + index
            ink = options.ink.indices.contains(offset) ? options.ink[offset] : "#ffffff"
        }
    }
}

final class AvatarTiles: Sendable {
    let images: [CGImage]
    init(images: [CGImage]) { self.images = images }
}

actor AvatarArtwork {
    static let shared = AvatarArtwork()
    private let cache = NSCache<NSString, AvatarTiles>()

    init() {
        cache.totalCostLimit = 18 * 1024 * 1024
        cache.countLimit = 96
    }

    // Redraw each tile to release the original atlas, which a cropped image alone would retain.
    func tiles(for sprite: AvatarSprite) -> AvatarTiles? {
        guard !Task.isCancelled else { return nil }
        let key = "\(sprite.name):\(sprite.cell ?? -1):\(sprite.pixels)" as NSString
        if let value = cache.object(forKey: key) { return value }
        guard let url = AvatarAssets.url(sprite.name, extension: "webp"),
              let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let atlas = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceShouldCacheImmediately: true,
                  kCGImageSourceThumbnailMaxPixelSize: sprite.pixels * 4
              ] as CFDictionary)
        else { return nil }
        let side = atlas.width / 4
        let pixels = min(side, sprite.pixels)
        var images: [CGImage] = []
        for i in sprite.cell.map({ [$0] }) ?? Array(0..<12) {
            guard !Task.isCancelled,
                  let tile = atlas.cropping(to: CGRect(x: i % 4 * side, y: i / 4 * side, width: side, height: side)),
                  let context = CGContext(data: nil, width: pixels, height: pixels, bitsPerComponent: 8,
                                          bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
            context.interpolationQuality = .high
            context.draw(tile, in: CGRect(x: 0, y: 0, width: pixels, height: pixels))
            guard let image = context.makeImage() else { return nil }
            images.append(image)
        }
        let value = AvatarTiles(images: images)
        cache.setObject(value, forKey: key, cost: images.reduce(0) { $0 + $1.bytesPerRow * $1.height })
        return value
    }
}

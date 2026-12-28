#if os(iOS)
import ImageIO
import SwiftUI
import TalosUI
import TalosModels

package struct TeamAvatar: View {
    @Environment(TeamStore.self) private var store: TeamStore?
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    private let owner: AgentMember?
    private let avatar: AgentAvatar?
    private let size: CGFloat

    package init(member: AgentMember, size: CGFloat) {
        self.init(avatar: member.avatar, size: size, owner: member)
    }

    init(avatar: AgentAvatar?, size: CGFloat, owner: AgentMember? = nil) {
        self.owner = owner
        self.avatar = avatar
        self.size = size
    }

    package var body: some View {
        if case let .preset(shape, color) = avatar {
            Self.shape(shape).icon(size, tint: Self.tint(color))
        } else if let owner, let store, ready, phase != .background, case .image = avatar {
            TeamPhoto(store: store, member: owner, size: size)
        } else {
            AgentFace.hexagon.icon(size)
        }
    }

    private static func shape(_ name: String) -> AgentFace {
        switch name {
        case "clover": .cloud
        case "arch": .arch
        case "petal": .star
        case "capsule": .tile
        case "hex": .hexagon
        case "kite": .kite
        case "pebble": .pebble
        case "frame": .frame
        case "wedge": .wedge
        default: .circle
        }
    }

    private static func tint(_ color: String) -> AgentFace {
        switch color {
        case "orange", "sand": .cloud
        case "olive", "mint": .arch
        case "lilac": .star
        case "coral", "pink", "red": .tile
        case "ink", "slate": .hexagon
        default: .circle
        }
    }
}

private struct TeamPhoto: View {
    let store: TeamStore
    let member: AgentMember
    let size: CGFloat
    @State private var thumbnail: CGImage?

    var body: some View {
        Group {
            if let thumbnail {
                Image(decorative: thumbnail, scale: 1).resizable().scaledToFill()
                    .frame(width: size, height: size).clipShape(Circle()).privacySensitive()
            } else {
                AgentFace.hexagon.icon(size)
            }
        }
        .task(id: member) {
            thumbnail = nil
            guard let data = await store.avatarImage(for: member),
                  let source = CGImageSourceCreateWithData(data as CFData, nil) else { return }
            thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: 160
            ] as CFDictionary)
        }
    }
}
#endif

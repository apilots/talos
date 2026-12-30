#if os(iOS)
import ImageIO
import SwiftUI
import TalosUI
import TalosModels

package struct TeamAvatar: View {
    @Environment(TeamStore.self) private var store: TeamStore?
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase
    @Environment(\.displayScale) private var scale
    private let owner: AgentMember?
    private let avatar: AgentAvatar?
    private let size: CGFloat
    private var live: TeamActivity?
    private var team: TeamActivity?
    private var historical = false
    private var track: String?
    private var uploaded: Data?

    package init(member: AgentMember, size: CGFloat, live: TeamActivity? = nil, team: TeamActivity? = nil,
                 historical: Bool = false) {
        self.init(avatar: member.avatar, size: size, owner: member)
        self.live = live
        self.team = team
        self.historical = historical
    }

    init(avatar: AgentAvatar?, size: CGFloat, owner: AgentMember? = nil, uploaded: Data? = nil,
         track: String? = nil, thumbnail: Bool = false) {
        self.owner = owner
        self.avatar = avatar
        self.size = size
        self.uploaded = uploaded
        self.track = track
        historical = thumbnail
    }

    private var activity: TeamActivity {
        guard !historical, track == nil, let owner else { return .idle }
        let current = live ?? store?.previews[owner.id]?.activity ?? .idle
        return current.resolved(for: owner, ready: ready, team: team)
    }

    package var body: some View {
        let status = activity
        Group {
            if case let .preset(shape, color, material) = avatar {
                canvas(shape, color, material, status)
            } else if case .image = avatar, ready, phase != .background {
                TeamPhoto(store: store, member: owner, uploaded: uploaded)
            } else {
                canvas("orbit", "ink", nil, status)
            }
        }
        .frame(width: size, height: size)
        .overlay(alignment: .bottomTrailing) {
            if case .image = avatar, ready, phase != .background, status != .idle {
                Circle().fill(status.indicator)
                    .frame(width: 10, height: 10)
                    .overlay(Circle().stroke(TalosPalette.base, lineWidth: 2))
                    .offset(x: 1, y: 1)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(LocalizedStringKey(status.label)))
        .accessibilityHidden(historical || track != nil || status == .idle)
    }

    private func canvas(_ shape: String, _ color: String, _ material: String?, _ status: TeamActivity) -> some View {
        AvatarCanvas(sprite: AvatarSprite(shape: shape, color: color, material: material,
                                          pixels: Int((size * scale).rounded(.up))),
                     track: track ?? status.rawValue, animate: !historical)
    }
}

private extension TeamActivity {
    var indicator: Color {
        switch self {
        case .queued, .paused, .offline: TalosPalette.muted
        case .waiting, .retrying: Color(avatarHex: "#d97706")
        case .completed: TalosPalette.green
        case .failed: .red
        default: TalosPalette.blue
        }
    }
}

private struct TeamPhoto: View {
    let store: TeamStore?
    let member: AgentMember?
    let uploaded: Data?
    private struct Request: Equatable {
        let owner: AgentMember?
        let uploaded: Data?
    }
    @State private var thumbnail: CGImage?

    var body: some View {
        GeometryReader { bounds in
            if let thumbnail {
                Image(decorative: thumbnail, scale: 1).resizable().scaledToFill()
                    .frame(width: bounds.size.width, height: bounds.size.height).clipShape(Circle()).privacySensitive()
            } else {
                Image(systemName: "person.crop.circle").resizable().foregroundStyle(.secondary)
            }
        }
        .task(id: Request(owner: member, uploaded: uploaded)) {
            thumbnail = nil
            let data: Data?
            if let uploaded { data = uploaded }
            else if let member { data = await store?.avatarImage(for: member) }
            else { data = nil }
            guard !Task.isCancelled, let data, let source = CGImageSourceCreateWithData(data as CFData, nil) else { return }
            thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: 384
            ] as CFDictionary)
        }
    }
}
#endif

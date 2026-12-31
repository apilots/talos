#if os(iOS)
import ImageIO
import SwiftUI
import TalosModels
import TalosUI

struct MessageGallery: View {
    let photos: [SessionAttachment]
    let reader: MessageFiles
    @State private var selection: String
    @Environment(\.dismiss) private var dismiss

    init(photos: [SessionAttachment], reader: MessageFiles, initial: String) {
        self.photos = photos
        self.reader = reader
        _selection = State(initialValue: initial)
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                if let index = photos.firstIndex(where: { $0.id == selection }) {
                    Text(verbatim: photos[index].filename).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    if photos.count > 1 {
                        Text(verbatim: "\(index + 1) / \(photos.count)").monospacedDigit()
                            .accessibilityIdentifier("message.gallery.page.\(index)")
                    }
                }
                Button { dismiss() } label: {
                    Image(systemName: "xmark.circle.fill").font(.title2).frame(width: 44, height: 44)
                }
                .accessibilityLabel("关闭")
                .accessibilityIdentifier("message.gallery.close")
            }.font(.subheadline).padding(.leading, 18).padding(.trailing, 8)
            TabView(selection: $selection) {
                ForEach(photos) { photo in
                    MessagePhoto(file: photo, reader: reader, fullscreen: true).tag(photo.id)
                }
            }.tabViewStyle(.page(indexDisplayMode: .never))
        }
        .foregroundStyle(.white).background(Color.black.ignoresSafeArea()).privacySensitive()
        .accessibilityAction(.escape) { dismiss() }
    }
}

struct MessagePhoto: View {
    let file: SessionAttachment
    let reader: MessageFiles
    let fullscreen: Bool
    @State private var image: CGImage?
    @State private var failure: String?
    @State private var revision = 0

    var body: some View {
        Group {
            if let image {
                Image(image, scale: 1, label: Text(verbatim: file.filename)).resizable()
                    .aspectRatio(contentMode: fullscreen ? .fit : .fill)
                    .accessibilityIdentifier(fullscreen ? "message.gallery.loaded" : "message.thumbnail.loaded")
            } else if let failure {
                if fullscreen {
                    VStack {
                        Text(LocalizedStringKey(failure))
                        Button("重试") { revision += 1 }.frame(minHeight: 44)
                    }
                } else {
                    Image(systemName: "photo.badge.exclamationmark")
                }
            } else { ProgressView().tint(fullscreen ? .white : TalosPalette.ink) }
        }
        .task(id: revision) {
            guard image == nil else { return }
            failure = nil
            do {
                switch try await reader.image(file) {
                case .image(let bytes):
                    let result = await Self.decode(bytes, limit: fullscreen ? 2560 : 640)
                    guard !Task.isCancelled, reader.scope.drafts.isCurrent else { return }
                    image = result
                    if result == nil { failure = "图片加载失败" }
                case .tooLarge: failure = "文件过大，无法在本机预览。"
                default: failure = "暂不支持预览此文件。"
                }
            } catch {
                guard !Task.isCancelled, reader.scope.drafts.isCurrent else { return }
                failure = reader.scope.explain(error, fallback: "图片加载失败")
            }
        }
    }

    private nonisolated static func decode(_ data: Data, limit: Int) async -> CGImage? {
        guard !Task.isCancelled, let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: limit
        ] as CFDictionary)
    }
}
#endif

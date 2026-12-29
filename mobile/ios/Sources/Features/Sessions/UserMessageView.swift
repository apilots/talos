import ExecutionFeature
import TalosModels

/// Use only structured user attachments. Markdown and provider text never trigger a read.
@MainActor
struct MessageFiles {
    let scope: SessionScope
    let projectID: String?

    func metadata(_ target: FilePreviewTarget) async throws -> SessionAttachment {
        guard scope.drafts.isCurrent, let service = scope.service as? any AttachmentPreviewServing else {
            throw ServiceError.invalidRequest
        }
        let file = try await service.attachment(fileID: target.id, projectID: projectID)
        try Task.checkCancellation()
        guard file.id == target.id, scope.drafts.owns(file), file.matches(projectID: projectID) else {
            throw ServiceError.forbidden
        }
        return file
    }

    func image(_ file: SessionAttachment) async throws -> AttachmentPreview {
        guard scope.drafts.owns(file), file.matches(projectID: projectID), file.isImage,
              let service = scope.service as? any AttachmentPreviewServing else { throw ServiceError.forbidden }
        let value = try await service.preview(file, projectID: projectID)
        try Task.checkCancellation()
        guard scope.drafts.isCurrent else { throw ServiceError.forbidden }
        return value
    }

    static func caption(_ message: SessionMessage, excluding targets: [FilePreviewTarget]) -> SessionMessage {
        let parts = message.parts.filter { part in
            guard case .fileReference(let id) = part else { return true }
            return !targets.contains { $0.id == id }
        }
        return SessionMessage(id: message.id, role: message.role, parts: parts, turnID: message.turnID, mode: message.mode)
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

struct UserMessageView: View {
    let message: SessionMessage
    let store: ConversationStore
    @Binding var preview: FilePreviewTarget?

    var body: some View {
        let targets = FilePreviewTarget.references(in: message)
        VStack(alignment: .trailing, spacing: 4) {
            if store.steeredMessageIDs.contains(message.id) {
                SteeringIndicator().id(message.id)
            }
            if targets.isEmpty {
                UserBubble(message: message)
            } else {
                AttachmentBubble(message: message, targets: targets,
                                 reader: MessageFiles(scope: store.scope, projectID: store.projectID), preview: $preview)
                    .id(ObjectIdentifier(store))
            }
        }
    }
}

private struct SteeringIndicator: View {
    @State private var showingActions = false

    var body: some View {
        Button { showingActions = true } label: {
            HStack(spacing: 6) {
                Image(systemName: "arrow.turn.down.right")
                Text("引导中")
                Image(systemName: "ellipsis")
            }
            .font(.caption.weight(.medium))
            .foregroundStyle(TalosPalette.muted)
            .padding(.horizontal, 6)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.vertical, -6)
        .accessibilityIdentifier("session.steered")
        .popover(isPresented: $showingActions) {
            VStack(alignment: .leading, spacing: 6) {
                // The gateway cannot recall a single steer. Never interrupt the turn here.
                Label("取消引导", systemImage: "xmark.circle")
                    .foregroundStyle(.secondary)
                    .accessibilityAddTraits(.isButton)
                    .disabled(true)
                Text("服务端暂不支持").font(.caption).foregroundStyle(.secondary)
            }
            .padding()
            .presentationCompactAdaptation(.popover)
        }
    }
}

private struct AttachmentBubble: View {
    let message: SessionMessage
    let targets: [FilePreviewTarget]
    let reader: MessageFiles
    @Binding var preview: FilePreviewTarget?
    @State private var metadata: [String: SessionAttachment] = [:]

    var body: some View {
        let photos = targets.compactMap { metadata[$0.id] }.filter(\.isImage)
        let caption = MessageFiles.caption(message, excluding: targets)
        VStack(alignment: .trailing, spacing: 6) {
            if !photos.isEmpty {
                SessionPhotos(photos: photos, reader: reader)
            }
            ForEach(targets.filter { metadata[$0.id]?.isImage != true }) { target in
                Button { preview = target } label: {
                    HStack {
                        Image(systemName: "doc.text")
                        if let file = metadata[target.id] { Text(verbatim: file.filename) }
                        else { Text("预览文件 \(target.id)") }
                        Image(systemName: "chevron.forward").font(.caption)
                    }
                    .lineLimit(2).truncationMode(.middle).font(.subheadline)
                    .padding(.horizontal, 12).frame(minHeight: 44)
                    .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 14))
                }.buttonStyle(.plain)
            }
            if !caption.parts.isEmpty || caption.mode != nil { UserBubble(message: caption) }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .privacySensitive()
        .task(id: targets) {
            for target in targets where metadata[target.id] == nil {
                guard !Task.isCancelled, reader.scope.drafts.isCurrent else { return }
                // Keep the explicit file button available on denied or interrupted reads.
                if let file = try? await reader.metadata(target) { metadata[target.id] = file }
            }
        }
    }
}

struct SessionPhotos: View {
    var identifier = "message.photo"
    let photos: [SessionAttachment]
    let reader: MessageFiles
    @State private var selected: SessionAttachment?

    var body: some View {
        if !photos.isEmpty {
            PhotoStack(identifier: identifier, photos: photos, reader: reader, selected: $selected)
                .fullScreenCover(item: $selected) { file in
                    MessageGallery(photos: photos, reader: reader, initial: file.id)
                }
        }
    }
}

private struct PhotoStack: View {
    let identifier: String
    let photos: [SessionAttachment]
    let reader: MessageFiles
    @Binding var selected: SessionAttachment?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var index = 0
    @GestureState private var drag: CGFloat = 0

    private var front: Int { min(index, photos.count - 1) }

    var body: some View {
        let count = min(photos.count, 3)
        let photo = photos[front]
        let layers = (0..<count).reversed().map { (depth: $0, file: photos[(front + $0) % photos.count]) }
        VStack(alignment: .center, spacing: 10) {
            ZStack {
                ForEach(layers, id: \.file.id) { layer in
                    let depth = layer.depth
                    MessagePhoto(file: layer.file, reader: reader, fullscreen: false)
                        .frame(width: 188, height: 150)
                        .background(TalosPalette.light)
                        .clipShape(RoundedRectangle(cornerRadius: 20, style: .continuous))
                        .shadow(color: .black.opacity(0.16), radius: 4, y: 2)
                        .rotationEffect(.degrees(Double(depth) * 5))
                        .offset(x: depth == 0 ? drag : CGFloat(depth) * 15)
                }
            }
            .padding(.trailing, CGFloat(count - 1) * 18)
            .padding(.vertical, CGFloat(count - 1) * 6)
            .contentShape(Rectangle())
            .onTapGesture { selected = photo }
            .accessibilityElement(children: .ignore)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { selected = photo }
            .accessibilityLabel(Text("预览图片") + Text(verbatim: " · " + photo.filename))
            .accessibilityIdentifier("\(identifier).\(photos.count).\(front)")
            .simultaneousGesture(swipe, including: photos.count > 1 ? .all : .subviews)
            .accessibilityAdjustableAction { direction in
                advance(direction == .increment ? 1 : -1)
            }
            if photos.count > 1 {
                Label("\(photos.count) 张图片", systemImage: "photo.stack")
                    .font(.caption).foregroundStyle(TalosPalette.muted)
            }
        }
        .padding(.trailing, 8)
    }

    private var swipe: some Gesture {
        DragGesture(minimumDistance: 16)
            .updating($drag) { value, offset, _ in
                let delta = value.translation
                guard !reduceMotion, abs(delta.width) > abs(delta.height) else { return }
                offset = max(-68, min(30, delta.width * 0.55))
            }
            .onEnded { value in
                let delta = value.translation
                guard abs(delta.width) > max(30, abs(delta.height)) else { return }
                advance(delta.width < 0 ? 1 : -1)
            }
    }

    private func advance(_ step: Int) {
        withAnimation(reduceMotion ? nil : .snappy(duration: 0.25)) {
            index = (front + step + photos.count) % photos.count
        }
    }
}
#endif

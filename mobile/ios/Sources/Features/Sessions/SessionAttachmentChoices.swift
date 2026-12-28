#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

enum SessionAttachmentChoice {
    case photo, document, existing, goal, loop
}

struct SessionAttachmentChoices: View {
    let kinds: [String]
    let goal: Bool
    let loop: Bool
    var selectedMode: AutomationMode? = nil
    let select: (SessionAttachmentChoice) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text("添加").font(.title3.weight(.semibold)).accessibilityAddTraits(.isHeader)
                    Spacer()
                    Button { dismiss() } label: {
                        Image(systemName: "xmark").frame(width: 44, height: 44)
                            .background(TalosPalette.light, in: Circle())
                    }
                    .accessibilityLabel("关闭")
                }
                .padding(.bottom, 10)
                if kinds.contains("image") { choice(.photo, "照片", "photo") }
                if kinds.contains("file") { choice(.document, "选择文件", "paperclip") }
                if !kinds.isEmpty { choice(.existing, "已有文件", "folder") }
                if kinds == ["image"] {
                    Text("当前模型仅支持图片。").font(.subheadline).foregroundStyle(TalosPalette.muted)
                        .padding(.vertical, 12)
                }
                if goal || loop {
                    Text("自动化").font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
                        .padding(.top, 22).padding(.bottom, 9)
                    if goal { choice(.goal, "Goal", SessionIcons.goal, detail: "持续推进一个目标", selected: selectedMode == .goal) }
                    if loop { choice(.loop, "Loop", SessionIcons.loop, detail: "循环执行", selected: selectedMode == .loop) }
                }
            }
            .padding(.horizontal, 23).padding(.vertical, 14)
        }
        .scrollBounceBehavior(.basedOnSize)
        .buttonStyle(.plain).foregroundStyle(TalosPalette.ink)
        .background(TalosPalette.panel.ignoresSafeArea())
        .presentationBackground(TalosPalette.panel).presentationCornerRadius(30)
        .presentationDetents([.height(440), .large]).presentationDragIndicator(.hidden)
    }

    private func choice(_ action: SessionAttachmentChoice, _ title: LocalizedStringKey,
                        _ symbol: String, detail: LocalizedStringKey? = nil, selected: Bool = false) -> some View {
        Button { select(action) } label: {
            HStack(spacing: 13) {
                Image(systemName: symbol).font(.title3).frame(width: 23).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.callout.weight(.medium))
                    if let detail { Text(detail).font(.footnote).foregroundStyle(TalosPalette.muted) }
                }
                Spacer()
                if selected {
                    Image(systemName: "checkmark").foregroundStyle(TalosPalette.blue).accessibilityHidden(true)
                }
            }
            .frame(minHeight: 57).contentShape(Rectangle())
            .overlay(alignment: .bottom) { TalosPalette.line.frame(height: 1) }
        }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

struct SessionAttachmentChips: View {
    let files: [SessionAttachment]
    let remove: (SessionAttachment) -> Void

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(files) { file in
                    Button { remove(file) } label: {
                        HStack(spacing: 7) {
                            Image(systemName: file.isImage ? "photo" : "doc.text")
                            Text(verbatim: file.filename).lineLimit(1).truncationMode(.middle)
                                .frame(maxWidth: 200)
                            Image(systemName: "xmark").foregroundStyle(TalosPalette.muted)
                        }
                        .font(.footnote).padding(.horizontal, 12).frame(minHeight: 44)
                        .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 14))
                    }
                    .accessibilityLabel("移除 \(file.filename)")
                }
            }
        }
        .buttonStyle(.plain)
        .privacySensitive()
    }
}

struct AttachmentProgressRows: View {
    let store: ConversationStore

    var body: some View {
        ForEach(store.uploads.items) { item in
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 8) {
                    Text(verbatim: item.name).lineLimit(1).truncationMode(.middle)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if item.failure == nil {
                        ProgressView(value: item.progress)
                            .accessibilityLabel("正在上传")
                            .accessibilityHint(Text(verbatim: item.name))
                    }
                    Button { store.uploads.remove(item.id, in: store) } label: {
                        Image(systemName: "xmark").frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("移除 \(item.name)")
                }
                if let failure = item.failure {
                    HStack(spacing: 8) {
                        Text(LocalizedStringKey(failure)).foregroundStyle(TalosPalette.gold)
                            .fixedSize(horizontal: false, vertical: true)
                        Spacer(minLength: 0)
                        Button { store.uploads.retry(item.id, in: store) } label: {
                            Text("重试").frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
                        }
                        .fixedSize().foregroundStyle(TalosPalette.blue)
                        .accessibilityValue(Text(verbatim: item.name))
                    }
                    .padding(.trailing, 12).padding(.bottom, 4)
                }
            }
            .font(.footnote).padding(.leading, 12)
            .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 14))
            .privacySensitive()
        }
    }
}
#endif

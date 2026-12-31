#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

enum SessionAttachmentChoice {
    case camera, photo, document, existing, mode(AutomationMode?)
}

struct SessionAttachmentChoices: View {
    let kinds: [String]
    let goal: Bool
    let loop: Bool
    var selectedMode: AutomationMode?
    var showPlugins: (() -> Void)?
    let select: (SessionAttachmentChoice) -> Void

    var body: some View {
        if !kinds.isEmpty {
            Section {
                if kinds.contains("image") {
                    Button("相机", systemImage: "camera") { select(.camera) }
                        .disabled(!UIImagePickerController.isSourceTypeAvailable(.camera))
                    Button("照片", systemImage: "photo.on.rectangle") { select(.photo) }
                }
                if kinds.contains("file") || kinds.contains("image") {
                    Button("文件", systemImage: "folder") { select(.document) }
                }
                Button("已有文件", systemImage: "doc.on.doc") { select(.existing) }
            }
        }
        if let showPlugins {
            Section {
                Button("插件", systemImage: "puzzlepiece.extension", action: showPlugins)
            }
        }
        if goal || loop {
            Section {
                if goal { mode(.goal, "Goal", SessionIcons.goal) }
                if loop { mode(.loop, "Loop", SessionIcons.loop) }
            }
        }
    }

    private func mode(_ mode: AutomationMode, _ title: LocalizedStringKey, _ symbol: String) -> some View {
        Toggle(isOn: Binding(get: { selectedMode == mode }, set: { select(.mode($0 ? mode : nil)) })) {
            Label(title, systemImage: symbol)
        }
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

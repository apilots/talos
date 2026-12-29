#if os(iOS)
import MarkdownUI
import SwiftUI
import TalosUI
import UIKit

/// Generated Markdown never starts a download. Attachments have their own scoped reader.
private struct LocalImagePlaceholder: ImageProvider, InlineImageProvider {
    func makeImage(url: URL?) -> some View { Image(systemName: "photo") }
    func image(with url: URL, label: String) async throws -> Image { Image(systemName: "photo") }
}

package struct AssistantMarkdown: View, Equatable {
    private let source: String

    package init(_ source: String) { self.source = source }

    package var body: some View {
        if let lines = AssistantText.simpleLines(source) {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(lines.indices, id: \.self) { index in
                    let line = lines[index]
                    HStack(alignment: .firstTextBaseline, spacing: 7) {
                        if let marker = line.marker {
                            Text(verbatim: marker).frame(minWidth: 17, alignment: .trailing)
                        }
                        Text(verbatim: line.text).fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            .font(.callout).foregroundStyle(TalosPalette.ink).lineSpacing(4)
            .textSelection(.enabled)
        } else {
            richContent
        }
    }

    private var richContent: some View {
        let blocks = AssistantText.blocks(source)
        return VStack(alignment: .leading, spacing: 12) {
            ForEach(blocks.indices, id: \.self) { index in
                switch blocks[index] {
                case .markdown(let text):
                    Markdown(text)
                case .table(let text):
                    Text(text).font(.callout).lineSpacing(5)
                }
            }
        }
        .markdownTheme(.talos)
        .markdownSoftBreakMode(.lineBreak)
        .markdownImageProvider(LocalImagePlaceholder())
        .markdownInlineImageProvider(LocalImagePlaceholder())
        .environment(\.openURL, OpenURLAction { url in
            AssistantText.isWebLink(url) ? .systemAction : .discarded
        })
        .textSelection(.enabled)
    }
}

struct CodeCopyButton: View {
    let code: String
    var copyLabel: LocalizedStringKey = "复制代码"
    @State private var copied = false

    var body: some View {
        Button {
            UIPasteboard.general.string = code
            copied = true
        } label: {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                .font(.footnote)
                .foregroundStyle(copied ? TalosPalette.green : TalosPalette.muted)
                .frame(width: 44, height: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(copied ? Text("已复制") : Text(copyLabel))
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .milliseconds(1600))
            if !Task.isCancelled { copied = false }
        }
    }
}

private extension Theme {
    static let talos = Theme.basic
        .text {
            ForegroundColor(TalosPalette.ink)
            FontSize(.em(0.95))
        }
        .strong { FontWeight(.semibold) }
        .link { ForegroundColor(TalosPalette.blue) }
        .code {
            FontFamilyVariant(.monospaced)
            FontSize(.em(0.9))
            BackgroundColor(TalosPalette.light)
        }
        .heading1 { heading($0, scale: 1.25) }
        .heading2 { heading($0, scale: 1.13) }
        .heading3 { heading($0, scale: 1.04) }
        .heading4 { heading($0, scale: 1) }
        .heading5 { heading($0, scale: 1) }
        .heading6 { heading($0, scale: 1) }
        .paragraph { block in
            block.label.fixedSize(horizontal: false, vertical: true)
                .relativeLineSpacing(.em(0.28))
                .markdownMargin(top: 0, bottom: 10)
        }
        .blockquote { block in
            block.label.markdownTextStyle { ForegroundColor(TalosPalette.dim) }
                .padding(.leading, 12)
                .overlay(alignment: .leading) { Capsule().fill(TalosPalette.muted.opacity(0.55)).frame(width: 3) }
                .markdownMargin(top: 6, bottom: 10)
        }
        .codeBlock { block in
            HStack(alignment: .top, spacing: 0) {
                ScrollView(.horizontal) {
                    Text(verbatim: block.content).font(.system(.footnote, design: .monospaced))
                        .lineSpacing(4).padding(12)
                }
                .scrollBounceBehavior(.basedOnSize)
                CodeCopyButton(code: block.content)
            }
            .background(TalosPalette.light.opacity(0.65), in: RoundedRectangle(cornerRadius: 12))
            .markdownMargin(top: 4, bottom: 12)
        }
        .thematicBreak { Divider().markdownMargin(top: 8, bottom: 12) }

    private static func heading(_ block: BlockConfiguration, scale: CGFloat) -> some View {
        block.label.markdownTextStyle {
            FontWeight(.semibold)
            FontSize(.em(scale))
        }
        .markdownMargin(top: 16, bottom: 7)
    }
}
#endif

import Foundation
import TalosModels

extension ExecutionStep {
    /// Only file_read results have an offset. Status text and other previews stay verbatim.
    package var filePreview: (path: String, numbered: String)? {
        guard tool.lowercased() == "read", let fileOffset, fileOffset >= 0, let output,
              let separator = output.firstIndex(where: \.isNewline) else { return nil }
        let path = String(output[..<separator])
        var lines = output[output.index(after: separator)...].split(omittingEmptySubsequences: false,
                                                                    whereSeparator: \.isNewline)
        if lines.last == "" { lines.removeLast() }
        guard fileOffset <= Int.max - lines.count else { return nil }
        let width = String(fileOffset + lines.count).count
        let numbered = lines.enumerated().map { index, line in
            if index == lines.count - 1 && line == "…" { return "…" }
            let number = String(fileOffset + index + 1)
            return String(repeating: " ", count: width - number.count) + number + "  " + line
        }
        return (path, numbered.joined(separator: "\n"))
    }
}

package enum DiffLine: Equatable {
    case added, removed, context

    package init(_ line: Substring) {
        if line.hasPrefix("+ ") { self = .added }
        else if line.hasPrefix("- ") { self = .removed }
        else { self = .context }
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

struct ExecutionDetails: View {
    let step: ExecutionStep

    var body: some View {
        VStack(alignment: .leading, spacing: 7) {
            if let file = step.filePreview {
                code(AttributedString(file.path), input: true)
                if !file.numbered.isEmpty {
                    Text("文件内容").detailHeading()
                    code(AttributedString(file.numbered))
                }
            } else {
                if let input = step.input {
                    if ExecutionGroup.Activity(tool: step.tool) == .commands {
                        HStack(alignment: .top, spacing: 0) {
                            code(AttributedString(input), input: true)
                            CodeCopyButton(code: input)
                        }
                    } else {
                        code(AttributedString(input), input: true)
                    }
                }
                if let output = step.output {
                    result(output)
                }
            }
            if let exitCode = step.exitCode {
                Text("退出码 \(String(exitCode))")
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(exitCode == 0 ? TalosPalette.muted : TalosPalette.gold)
            }
        }
        .textSelection(.enabled)
        .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder private func result(_ output: String) -> some View {
        switch ExecutionGroup.Activity(tool: step.tool) {
        case .edit:
            Text("文件变更").detailHeading()
            // The SDK includes the path before each file's diff. The first may already be visible.
            let changes = step.input.flatMap { path in
                output.hasPrefix(path + "\n") ? String(output.dropFirst(path.count + 1)) : nil
            } ?? output
            code(styledLines(changes) { line, text in
                switch DiffLine(line) {
                case .added:
                    text.foregroundColor = TalosPalette.green
                    text.backgroundColor = TalosPalette.green.opacity(0.10)
                case .removed:
                    text.foregroundColor = Color.red
                    text.backgroundColor = Color.red.opacity(0.08)
                case .context: break
                }
            })
        case .search:
            Text("搜索结果").detailHeading()
            // A long workspace path must not push the match off the phone screen.
            Text(verbatim: output)
                .font(.system(.caption, design: .monospaced))
                .foregroundStyle(TalosPalette.ink).lineSpacing(4)
                .fixedSize(horizontal: false, vertical: true)
                .padding(11).frame(maxWidth: .infinity, alignment: .leading)
                .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 10))
                .accessibilityIdentifier("execution.output")
        case .lookup:
            Text("工具指引").detailHeading()
            AssistantMarkdown(output).equatable().font(.subheadline)
        case .web:
            Text("网页结果").detailHeading()
            Text(styledLines(output) { line, text in
                if let url = URL(string: String(line)), AssistantText.isWebLink(url) {
                    text.link = url
                }
            })
            .font(.footnote).lineSpacing(4).foregroundStyle(TalosPalette.dim)
            .tint(TalosPalette.blue)
            .accessibilityIdentifier("execution.output")
        case .commands, .read, .other:
            Text("工具输出").detailHeading()
            code(AttributedString(output))
        }
    }

    private func code(_ content: AttributedString, input: Bool = false) -> some View {
        ScrollView(.horizontal) {
            Text(content)
                .font(.system(.footnote, design: .monospaced))
                .foregroundStyle(TalosPalette.ink)
                .lineSpacing(4)
                .padding(11)
                .accessibilityIdentifier(input ? "execution.input" : "execution.output")
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 10))
    }

    private func styledLines(_ output: String, style: (Substring, inout AttributedString) -> Void) -> AttributedString {
        var result = AttributedString()
        let lines = output.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline)
        for (index, line) in lines.enumerated() {
            if index != 0 { result.append(AttributedString("\n")) }
            var text = AttributedString(String(line))
            style(line, &text)
            result.append(text)
        }
        return result
    }
}

private extension Text {
    func detailHeading() -> some View {
        font(.caption.weight(.medium)).foregroundStyle(TalosPalette.muted)
    }
}
#endif

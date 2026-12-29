import Foundation

/// Screen-friendly projections of assistant replies.
enum AssistantText {
    enum Block {
        case markdown(String)
        case table(AttributedString)
    }

    struct Line: Equatable {
        let marker: String?
        let text: String
    }

    private static let richSyntax = CharacterSet(charactersIn: "`*_[~<>&|\\@")

    // Avoid a rich view hierarchy for simple paragraphs and flat lists.
    // Leave ambiguous syntax and styled content to MarkdownUI.
    static func simpleLines(_ source: String) -> [Line]? {
        guard !source.isEmpty, source.utf8.count <= 8192,
              source.rangeOfCharacter(from: richSyntax) == nil,
              !source.contains("://"), !source.localizedCaseInsensitiveContains("www."),
              let parsed = try? AttributedString(markdown: source) else { return nil }
        var lines: [Line] = []
        var lastItem: Int?
        for run in parsed.runs {
            guard let parts = run.presentationIntent?.components,
                  case .paragraph = parts.first?.kind, run.inlinePresentationIntent == nil,
                  run.link == nil else { return nil }
            let marker: String?
            if parts.count == 1 {
                marker = nil
            } else if parts.count == 3, case .listItem(let number) = parts[1].kind,
                      parts[1].identity != lastItem {
                lastItem = parts[1].identity
                switch parts[2].kind {
                case .unorderedList: marker = "•"
                case .orderedList: marker = "\(number)."
                default: return nil
                }
            } else { return nil }
            lines.append(Line(marker: marker, text: String(parsed.characters[run.range])))
        }
        return lines.isEmpty ? nil : lines
    }

    static func isWebLink(_ url: URL) -> Bool {
        ["https", "http"].contains(url.scheme?.lowercased() ?? "") && url.host?.isEmpty == false
    }

    // Preserve compact phone tables. Leave fenced examples intact for the Markdown parser.
    static func blocks(_ source: String) -> [Block] {
        guard source.contains("|") && source.contains("--"),
              !source.contains("```"), !source.contains("~~~") else { return [.markdown(source)] }
        let lines = source.components(separatedBy: "\n")
        var result = [Block]()
        var start = 0
        var cursor = 0
        while cursor < lines.count {
            let line = lines[cursor].trimmingCharacters(in: .whitespaces)
            guard line.hasPrefix("|"), line.hasSuffix("|") else {
                cursor += 1
                continue
            }
            let first = cursor
            repeat {
                cursor += 1
                if cursor == lines.count { break }
                let next = lines[cursor].trimmingCharacters(in: .whitespaces)
                if !next.hasPrefix("|") || !next.hasSuffix("|") { break }
            } while true
            let group = lines[first..<cursor]
            guard group.count >= 2, group.dropFirst().first?.contains("--") == true else { continue }
            if first > start {
                result.append(.markdown(lines[start..<first].joined(separator: "\n")))
            }
            result.append(.table(stacked(group) ?? AttributedString(group.joined(separator: "\n"))))
            start = cursor
        }
        if start < lines.count { result.append(.markdown(lines[start...].joined(separator: "\n"))) }
        return result
    }

    private static func sanitized(_ input: AttributedString) -> AttributedString {
        var text = input
        // Do not let generated content open arbitrary URL schemes.
        text.link = nil
        for run in input.runs.reversed() where run.inlinePresentationIntent?.contains(.inlineHTML) == true {
            let tag = String(input[run.range].characters).lowercased()
            if ["<br>", "<br/>", "<br />"].contains(tag) {
                text.replaceSubrange(run.range, with: AttributedString("\n"))
            }
        }
        return text
    }

    private static func stacked(_ lines: ArraySlice<String>) -> AttributedString? {
        // Markdown permits truncating surplus cells. Keep the original text in that case.
        let widths = lines.map { $0.replacingOccurrences(of: "\\|", with: "").filter { $0 == "|" }.count }
        guard let width = widths.first, widths.allSatisfy({ $0 == width }),
              let parsed = try? AttributedString(markdown: lines.joined(separator: "\n")) else { return nil }
        var rows = [[AttributedString]]()
        var lastRow: Int?
        for run in parsed.runs {
            guard let parts = run.presentationIntent?.components, parts.count >= 3,
                  case .tableCell(let column) = parts[0].kind, case .table = parts[2].kind else { return nil }
            if lastRow != parts[1].identity {
                rows.append([])
                lastRow = parts[1].identity
            }
            let i = rows.count - 1
            while rows[i].count <= column { rows[i].append(AttributedString()) }
            var value = AttributedString(parsed[run.range])
            value.presentationIntent = nil
            rows[i][column] += sanitized(value)
        }
        guard let titles = rows.first, rows.count > 1, rows.count == lines.count - 1, !titles.isEmpty else { return nil }
        var result = AttributedString()
        for row in rows.dropFirst() {
            guard row.count == titles.count else { return nil }
            if !result.characters.isEmpty { result += AttributedString("\n\n") }
            for (column, value) in row.enumerated() {
                if column > 0 { result += AttributedString("\n") }
                var label = titles[column]
                label.inlinePresentationIntent = .stronglyEmphasized
                result += label + AttributedString("  ") + value
            }
        }
        return result
    }
}

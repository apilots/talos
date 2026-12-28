import Foundation

/// Stack table cells under their column names so a long row fits a phone or a child sheet.
enum AssistantText {
    enum Block {
        case markdown(String)
        case table(AttributedString)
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

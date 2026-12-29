import Foundation

public struct ComposerSkill: Sendable, Equatable {
    public let name: String
    let title: String
    let summary: String
    let scope: String

    public init(name: String, displayName: String?, summary: String, scope: String) {
        self.name = name
        let title = displayName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        self.title = title.isEmpty ? name : title
        self.summary = summary
        self.scope = scope
    }
}

public protocol ComposerSkillServing: Sendable {
    func suggestSkills(query: String) async throws -> [ComposerSkill]
    func pluginSkills() async throws -> [ComposerSkill]
}

enum ComposerCommand: String, CaseIterable {
    case compact, clear, status, model, goal, loop

    static func available(hasSessionCommands: Bool, hasModels: Bool, goal: Bool, loop: Bool) -> [Self] {
        allCases.filter {
            switch $0 {
            case .compact, .clear, .status: hasSessionCommands
            case .model: hasModels
            case .goal: goal
            case .loop: loop
            }
        }
    }
}

enum ComposerSuggestion: Equatable {
    case command(ComposerCommand)
    case skill(ComposerSkill)
}

// UITextView selections and WebUI cursor offsets both use UTF-16.
struct ComposerTrigger: Equatable {
    let slash: Bool
    let range: NSRange
    let query: String

    private static func queryCharacter(_ c: Character) -> Bool {
        c.isASCII && (c.isLetter || c.isNumber || "_.-".contains(c))
    }

    static func active(in text: String, selection: NSRange, composing: Bool) -> Self? {
        guard !composing, selection.length == 0, let cursor = Range(selection, in: text)?.lowerBound,
              cursor == text.endIndex || !queryCharacter(text[cursor]) else { return nil }
        var start = cursor
        while start > text.startIndex {
            let previous = text.index(before: start)
            if !queryCharacter(text[previous]) { break }
            start = previous
        }
        guard start > text.startIndex else { return nil }
        let marker = text.index(before: start)
        let slash = text[marker] == "/"
        guard slash || text[marker] == "$" else { return nil }
        if marker > text.startIndex {
            let boundary = text[text.index(before: marker)]
            guard boundary.isWhitespace || boundary == "\u{feff}" ||
                    (!slash && "([{\"'，。！？：；".contains(boundary)) else { return nil }
        }
        return Self(slash: slash, range: NSRange(marker..<cursor, in: text), query: String(text[start..<cursor]))
    }

    func suggestions(commands: [ComposerCommand], skills: [ComposerSkill]) -> [ComposerSuggestion] {
        let matches = commands.filter { slash && $0.rawValue.hasPrefix(query.lowercased()) }
        let visible = skills.filter { skill in
            guard skill.scope == "system", let mode = ComposerCommand(rawValue: skill.name),
                  mode == .goal || mode == .loop else { return true }
            return !commands.contains(mode)
        }
        return matches.map(ComposerSuggestion.command) + visible.map(ComposerSuggestion.skill)
    }

    func replacing(in text: String, skill: String?) -> ComposerEdit? {
        guard let match = Range(range, in: text) else { return nil }
        let replacement = skill.map { "$" + $0 + (match.upperBound == text.endIndex ? " " : "") } ?? ""
        return ComposerEdit(text: text.replacingCharacters(in: match, with: replacement),
                            cursor: range.location + replacement.utf16.count)
    }
}

struct ComposerEdit {
    let text: String
    let cursor: Int

    static func insertPlugin(_ name: String, in text: String, selection: NSRange) -> Self? {
        guard let match = Range(selection, in: text) else { return nil }
        let prefix = text[..<match.lowerBound]
        let suffix = text[match.upperBound...]
        let before = prefix.isEmpty || prefix.last?.isWhitespace == true ? "" : " "
        let after = suffix.first?.isWhitespace == true ? "" : " "
        let replacement = before + "$" + name + after
        return Self(text: text.replacingCharacters(in: match, with: replacement),
                    cursor: selection.location + replacement.utf16.count)
    }
}

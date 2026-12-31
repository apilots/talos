import Foundation
import TalosModels

/// A candidate for an explicit user action. The owning Computer must authorize each read.
package struct FilePreviewTarget: Identifiable, Equatable {
    package let id: String

    package init(id: String) { self.id = id }

    package static func unique(_ ids: [String]) -> [Self] {
        var seen = Set<String>()
        return ids.compactMap {
            guard $0.range(of: #"\A[A-Za-z0-9_-]+\z"#, options: .regularExpression) != nil,
                  seen.insert($0).inserted else { return nil }
            return Self(id: $0)
        }
    }

    package static func references(in message: SessionMessage) -> [Self] {
        let ids = message.parts.flatMap { part -> [String] in
            switch part {
            case .fileReference(let id): return [id]
            case .text(let text) where message.role == .assistant && text.contains("talos-file://"):
                guard let pattern = try? NSRegularExpression(pattern: #"\]\(talos-file://([A-Za-z0-9_-]+)\)"#)
                else { return [] }
                return pattern.matches(in: text, range: NSRange(text.startIndex..., in: text)).compactMap {
                    Range($0.range(at: 1), in: text).map { String(text[$0]) }
                }
            default: return []
            }
        }
        return unique(ids)
    }
}

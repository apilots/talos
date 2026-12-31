import TalosModels

enum SessionChange { case pin(Bool), rename(String), delete }

extension SessionSnapshot {
    var previewMessages: [SessionMessage] {
        messages.reversed().lazy.filter { message in
            message.role != .system && message.parts.contains { part in
                if case .text(let text) = part { return text.contains { !$0.isWhitespace } }
                return true
            }
        }.prefix(3).reversed()
    }
}

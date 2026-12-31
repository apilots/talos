#if os(iOS)
import ExecutionFeature
import SwiftUI
import TalosModels
import TalosUI

/// A single history read. Never attach the conversation's event stream or draft.
struct SessionPreview: View {
    let scope: SessionScope
    let id: String
    @Environment(\.locale) private var locale
    @State private var messages: [SessionMessage]?
    @State private var failure: String?

    var body: some View {
        Group {
            if let failure {
                Text(LocalizedStringKey(failure)).foregroundStyle(TalosPalette.muted)
            } else if let messages {
                if messages.isEmpty {
                    Text("暂无消息").foregroundStyle(TalosPalette.muted)
                } else {
                    VStack(alignment: .leading, spacing: 16) {
                        ForEach(messages) { message in
                            let text = message.displayText(locale: locale)
                            let excerpt = text.count > 500 ? "…" + String(text.suffix(500)) : text
                            if message.role == .user {
                                UserBubble(text: excerpt, mode: message.mode)
                            } else if message.role == .subagentReport {
                                SubagentReportRow(text: excerpt)
                            } else {
                                AssistantMarkdown(excerpt)
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(minHeight: 268)
                    .allowsHitTesting(false)
                }
            } else {
                ProgressView()
            }
        }
        .padding(16)
        .frame(width: 318, height: 300, alignment: messages?.isEmpty == false ? .bottom : .center)
        .clipped()
        .foregroundStyle(TalosPalette.ink)
        .background(TalosPalette.base)
        .task(id: id) {
            guard scope.drafts.isCurrent else { return }
            do {
                let snapshot = try await scope.service.snapshot(sessionID: id)
                guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                messages = snapshot.previewMessages
            } catch {
                guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                failure = scope.explain(error, fallback: "暂时无法获取会话。")
            }
        }
    }
}
#endif

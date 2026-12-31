#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct ComposerResponseView: View {
    let response: ComposerResponse
    let model: String
    let store: ConversationStore
    @State private var usage: SessionActionState?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 7) {
                if response.running {
                    ProgressView().controlSize(.small)
                } else if response == .status {
                    Image(systemName: "gauge.with.dots.needle.50percent")
                } else if response == .compacted("cancelled") {
                    Image(systemName: "stop.circle")
                } else if response.dismissalDelay != nil {
                    Image(systemName: "checkmark.circle").foregroundStyle(TalosPalette.green)
                } else {
                    Image(systemName: "exclamationmark.triangle").foregroundStyle(TalosPalette.gold)
                }
                Text(copy.title).fontWeight(.semibold)
                Spacer(minLength: 0)
                if response == .status {
                    let active = store.snapshot?.activeTurnID != nil
                    Circle().fill(active ? TalosPalette.blue : TalosPalette.green).frame(width: 6, height: 6)
                    Text(active ? "执行中" : "就绪").font(.caption)
                }
                if !response.running {
                    Button { store.composerResponse = nil } label: {
                        Image(systemName: "xmark").frame(width: 44, height: 44).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).accessibilityLabel("关闭")
                }
            }
            .frame(minHeight: 44).padding(.leading, 14)
            .foregroundStyle(TalosPalette.ink)
            Group {
                if response == .status {
                    status
                } else if response == .modelChanged {
                    Text(verbatim: model)
                } else if let detail = copy.detail {
                    Text(detail)
                }
            }
            .font(.caption)
            .padding(.horizontal, 14).padding(.bottom, 12)
        }
        .font(.footnote)
        .foregroundStyle(TalosPalette.dim)
        .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 18))
        .overlay(RoundedRectangle(cornerRadius: 18).strokeBorder(TalosPalette.line))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("session.commandResponse")
    }

    private func tokens(_ count: Int) -> String {
        count.formatted(.number.notation(.compactName).precision(.fractionLength(0...1))
            .locale(Locale(identifier: "en_US")))
    }

    private var status: some View {
        VStack(alignment: .leading, spacing: 6) {
            LabeledContent("模型") { Text(verbatim: model) }
            LabeledContent("项目") {
                if let name = store.project?.name ?? store.projectID { Text(verbatim: name) }
                else { Text("未关联项目") }
            }
            if let id = store.sessionID {
                LabeledContent("会话") {
                    Text(verbatim: id.count > 22 ? "\(id.prefix(8))…\(id.suffix(6))" : id)
                        .monospaced().accessibilityLabel(Text(verbatim: id))
                }
            }
            if let used = usage?.contextUsedTokens, let limit = usage?.contextWindowTokens, limit > 0 {
                let fraction = min(1, max(0, Double(used) / Double(limit)))
                let percent = fraction.formatted(.percent.precision(.fractionLength(1)))
                LabeledContent("上下文") {
                    Text(verbatim: "\(tokens(used)) / \(tokens(limit)) tokens")
                }
                ProgressView(value: fraction).tint(TalosPalette.blue).accessibilityLabel("上下文")
                HStack {
                    Text("已使用 \(percent)")
                    Spacer()
                    Text("剩余 \(tokens(max(0, limit - used))) tokens")
                }
            }
            if let total = usage?.sessionTotalTokens { Text("会话累计 \(tokens(total)) tokens") }
        }
        .monospacedDigit()
        .task(id: store.snapshot?.activeTurnID) {
            guard let id = store.sessionID else { return }
            let current = try? await store.scope.management?.actions(sessionID: id, projectID: store.projectID)
            if !Task.isCancelled, store.scope.drafts.isCurrent, store.sessionID == id { usage = current }
        }
    }

    private var copy: (title: LocalizedStringKey, detail: LocalizedStringKey?) {
        switch response {
        case .status: return ("会话状态", nil)
        case .modelChanged: return ("模型已切换", nil)
        case .clearing: return ("正在清除上下文…", nil)
        case .cleared: return ("会话上下文已清除", "历史记录和 Token 计数已重置。")
        case .failure(let operation, let message):
            let title: LocalizedStringKey = switch operation {
            case .clear: "清除会话失败"
            case .compact: "无法压缩上下文"
            case .model: "模型切换失败"
            }
            return (title, LocalizedStringKey(message))
        case .compacting(let stage):
            let detail: LocalizedStringKey = switch stage {
            case "summarizing": "正在总结较早的对话，并保留最近的工作…"
            case "rebuilding_prompt": "正在使用压缩后的历史重建提示词…"
            case "trimming": "正在裁剪较早的上下文以适应模型限制…"
            default: "正在准备会话上下文…"
            }
            return ("正在压缩上下文…", detail)
        case .compactionFinished: return ("上下文压缩已完成。", nil)
        case .compacted(let outcome):
            switch outcome {
            case "applied": return ("上下文已压缩", "可以使用更新后的上下文继续对话。")
            case "no_changes": return ("上下文无需压缩", "没有新的会话历史需要压缩。")
            case "trimmed_fallback_applied": return ("上下文已裁剪", "已裁剪较早的上下文以适应模型限制。")
            case "rejected_missing_summary": return ("上下文未变更", "未能生成可用的会话摘要。")
            case "failed_context_still_too_large": return ("上下文仍然过大", "压缩后上下文仍超出模型限制。")
            case "failed_provider_error": return ("无法压缩上下文", "模型服务暂不可用，请稍后重试。")
            case "failed_internal_error": return ("无法压缩上下文", "内部错误中断了上下文压缩。")
            case "cancelled": return ("压缩已停止", "会话上下文未发生变更。")
            default: return ("无法压缩上下文", "当前会话上下文压缩失败。")
            }
        }
    }
}
#endif

import Foundation
import TalosModels

/// A Primary handoff can resolve in another Turn. Lack of an assistant bubble
/// alone does not establish failure or a missing response.
enum TeamTurnStatus: Equatable {
    case failed(TurnFailureReason)
    case stopped, noReply, assigned

    var explanation: String {
        switch self {
        case .stopped, .failed(.cancelled): "本轮已停止。"
        case .assigned: "已分配工作。可在「工作记录」中查看进度。"
        case .noReply, .failed(.missingDecision), .failed(.invalidDecision), .failed(.decisionTooLong):
            "这次没能回复，请稍后再试。"
        case .failed(.staleDecision): "对话已更新，请刷新后再试。"
        case .failed(.attachment): "附件不可用。请检查文件后重新发送。"
        case .failed(.codexThreadActiveWriter): "此对话正在另一个 Codex 客户端中使用。请先在那里关闭该对话，再手动重试。"
        case .failed(.acpOperation): "本次未收到回复。电脑上的助手未能完成请求，请稍后重试。"
        case .failed(.authentication): "模型服务需要登录。请先在电脑上登录，再重新发送。"
        case .failed(.unavailable): "服务暂时不可用。请检查电脑上的模型服务，稍后重试。"
        case .failed(.modelNotConfigured): "尚未配置模型。请先在电脑上配置可用模型。"
        case .failed(.permission): "没有执行此请求的权限。请检查账号和电脑权限。"
        case .failed(.limit): "已达用量上限。请检查可用额度后重试。"
        case .failed(.context): "会话内容超出模型上限。请缩短输入或压缩上下文后重试。"
        case .failed(.timeout): "请求超时。请检查连接后重试。"
        case .failed(.invalidRequest): "助手无法处理此请求。请修改问题后重试。"
        case .failed(.unknown): "助手未能完成请求。请刷新会话，确认结果后再重试。"
        }
    }

    var allowsEditing: Bool {
        switch self {
        case .failed, .noReply: true
        case .stopped, .assigned: false
        }
    }

    static func result(messages: [SessionMessage], receipts: [AgentReceipt],
                       failure: TurnFailureReason?, hasContact: Bool) -> TeamTurnStatus? {
        if let failure { return .failed(failure) }
        if receipts.contains(where: { $0.kind == "failed" }) || messages.contains(where: { $0.parts == [.turnFailed] }) {
            return .failed(.unknown)
        }
        if receipts.contains(where: { $0.kind == "stopped" }) { return .stopped }
        guard messages.contains(where: { $0.role == .user }),
              !messages.contains(where: { $0.role == .assistant && !$0.isCommentary && !$0.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }),
              !receipts.contains(where: { !$0.fileIDs.isEmpty || $0.kind == "activity" }) else { return nil }
        if receipts.contains(where: { $0.kind == "handoff" }) { return hasContact ? nil : .assigned }
        return .noReply
    }
}

extension ConversationStore {
    /// Editing must never replace a draft or silently discard an attachment.
    func teamQuestion(turnID: String) -> String? {
        guard let snapshot, snapshot.activeTurnID == nil, snapshot.completedTurnIDs.contains(turnID),
              canRecall, draftFailure == nil, draft.pending == nil, draft.text.isEmpty,
              draft.attachments.isEmpty, uploads.items.isEmpty, draft.mode == nil else { return nil }
        let prompts = snapshot.messages.filter { $0.turnID == turnID && $0.role == .user }
        guard prompts.count == 1, let prompt = prompts.first, prompt.mode == nil,
              prompt.steering == nil, prompt.parts.count == 1,
              case .text(let text) = prompt.parts[0], !text.isEmpty else { return nil }
        return text
    }
}

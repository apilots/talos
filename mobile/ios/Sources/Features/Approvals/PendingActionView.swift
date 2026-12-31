import TalosModels

extension PendingAction {
    /// Prefer denial. Keep cancellation only if the server offers no denial.
    package var sandboxButtons: [Decision] {
        let decline: Decision = allows(.decision(.deny)) ? .deny : .cancel
        return [decline, .allowOnce].filter { allows(.decision($0)) }
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

package struct PendingActionView: View {
    let action: PendingAction
    let context: String?
    let submitting: Bool
    let respond: (ActionResponse) -> Void

    package init(action: PendingAction, submitting: Bool, context: String? = nil,
                 respond: @escaping (ActionResponse) -> Void) {
        self.context = context
        self.action = action
        self.submitting = submitting
        self.respond = respond
    }

    package var body: some View {
        ActionForm(action: action, context: context, submitting: submitting, respond: respond)
            .id(action)
    }
}

private struct ActionForm: View {
    let action: PendingAction
    let context: String?
    let submitting: Bool
    let respond: (ActionResponse) -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var selection: ActionResponse?
    @State private var confirming: PendingAction.Decision?
    @State private var showingDirectory = false
    private var answer: Binding<String> {
        Binding {
            if case .answer(let text) = selection { return text }
            return ""
        } set: { text in
            selection = text.isEmpty ? nil : .answer(text)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            switch action.request {
            case .sandbox(let tool, let reason, let scope, _):
                VStack(alignment: .leading, spacing: 9) {
                    scopeDetails(scope, tool: tool, reason: reason)
                    sandboxChoices
                }
            case .permission(let title, let description, let subject, let options):
                heading(Text("外部智能体权限"))
                Text(verbatim: title).font(.callout.weight(.medium))
                subjectDetails(subject)
                if let description { descriptionText(description) }
                ForEach(options) { option in
                    choice(.option(option.id), Text(verbatim: option.label), detail: Text(option.kind.title))
                }
                choice(.cancelPermission, Text("取消请求"))
                submitButton
            case .question(let header, let prompt, let options):
                (header.isEmpty ? Text("需要回答") : Text(verbatim: header)).font(.headline)
                metadata([context])
                descriptionText(prompt)
                ForEach(options) { option in
                    choice(.option(option.id), Text(verbatim: option.label),
                           detail: option.description.isEmpty ? nil : Text(verbatim: option.description))
                }
                TextField("输入自己的回答", text: answer, axis: .vertical)
                    .font(.callout).padding(12)
                    .background(TalosPalette.base, in: RoundedRectangle(cornerRadius: 11))
                if answer.wrappedValue.utf8.count > 4096 {
                    Text("回答过长，最多支持 4096 字节。").font(.caption)
                }
                submitButton
            }
        }
        .foregroundStyle(TalosPalette.ink)
        .fixedSize(horizontal: false, vertical: true)
        .disabled(submitting)
        .privacySensitive()
        .padding(16)
        .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 19))
    }

    private func heading(_ title: Text) -> some View {
        HStack(spacing: 7) {
            Image(systemName: "checkmark.shield").foregroundStyle(TalosPalette.gold)
            title
        }
        .font(.headline)
    }

    @ViewBuilder private func metadata(_ values: [String?]) -> some View {
        let line = values.compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
        if !line.isEmpty {
            Text(verbatim: line).font(.footnote).foregroundStyle(TalosPalette.muted)
                .textSelection(.enabled)
        }
    }

    private func commandPreview(_ command: String) -> some View {
        Text(verbatim: command).font(.system(.footnote, design: .monospaced))
            .lineSpacing(4).textSelection(.enabled)
            .padding(.vertical, 11).padding(.horizontal, 12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(TalosPalette.base, in: RoundedRectangle(cornerRadius: 11))
    }

    private func descriptionText(_ text: String) -> some View {
        Text(verbatim: text).font(.subheadline).lineSpacing(4)
            .foregroundStyle(TalosPalette.dim).textSelection(.enabled)
    }

    private var sandboxChoices: some View {
        let layout = typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 8))
            : AnyLayout(HStackLayout(spacing: 8))
        return layout {
            if submitting {
                Text("正在提交…").font(.footnote).frame(maxWidth: .infinity, minHeight: 44)
            } else if let confirming {
                // Move confirmation away from the original tap to avoid accidental double taps.
                if confirming == .allowOnce {
                    confirmButton(confirming)
                    backButton
                } else {
                    backButton
                    confirmButton(confirming)
                }
            } else {
                ForEach(action.sandboxButtons, id: \.self) { decision in
                    sandboxButton(decision)
                }
            }
        }
        .buttonStyle(.plain)
    }

    private func sandboxButton(_ decision: PendingAction.Decision) -> some View {
        Button { confirming = decision } label: {
            actionLabel(decision.title, primary: decision == .allowOnce)
        }
    }

    private var backButton: some View {
        Button { confirming = nil } label: {
            actionLabel("返回", primary: false)
        }
    }

    private func confirmButton(_ decision: PendingAction.Decision) -> some View {
        Button {
            guard !submitting, action.allows(.decision(decision)) else { return }
            confirming = nil
            respond(.decision(decision))
        } label: {
            actionLabel(decision.confirmationTitle, primary: true)
        }
    }

    private func actionLabel(_ title: LocalizedStringKey, primary: Bool) -> some View {
        Text(title)
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(primary ? TalosPalette.base : TalosPalette.ink)
            .padding(.horizontal, 6)
            .frame(minWidth: 44, maxWidth: .infinity, minHeight: 44)
            .background(primary ? TalosPalette.ink : TalosPalette.raised, in: Capsule())
    }

    private var submitButton: some View {
        let enabled = selection.map(action.allows) == true
        return Button {
            guard let selection, !submitting, action.allows(selection) else { return }
            self.selection = nil
            respond(selection)
        } label: {
            Group {
                if submitting {
                    Text("正在提交…")
                } else {
                    Text("确认提交")
                }
            }
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(enabled || submitting ? TalosPalette.base : TalosPalette.muted)
            .frame(maxWidth: .infinity, minHeight: 45)
            .background(enabled || submitting ? TalosPalette.ink : TalosPalette.light, in: Capsule())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
    }

    private func choice(_ response: ActionResponse, _ label: Text, detail: Text? = nil) -> some View {
        let selected = selection == response
        return Button {
            selection = response
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 4) {
                    label
                    if let detail { detail.font(.caption).foregroundStyle(TalosPalette.muted) }
                }
                Spacer()
                Image(systemName: selected ? "checkmark.circle.fill" : "chevron.right")
                    .foregroundStyle(selected ? TalosPalette.blue : TalosPalette.muted)
            }
            .font(.subheadline)
            .multilineTextAlignment(.leading)
            .frame(maxWidth: .infinity, minHeight: 50, alignment: .leading)
            .overlay(alignment: .top) { Rectangle().fill(TalosPalette.line).frame(height: 1) }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func fact(_ label: LocalizedStringKey, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(label).font(.caption).foregroundStyle(.secondary)
            Text(verbatim: value).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
        }
    }

    @ViewBuilder private func scopeDetails(_ scope: PendingAction.Scope, tool: String,
                                           reason: PendingAction.Reason) -> some View {
        switch scope {
        case .command(let command, let directory, let risk):
            Button { showingDirectory.toggle() } label: {
                HStack(spacing: 6) {
                    heading(Text(reason.title))
                    Image(systemName: showingDirectory ? "chevron.up" : "chevron.down")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(TalosPalette.muted)
                }
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(showingDirectory ? Text("已展开") : Text("已折叠"))
            if showingDirectory { metadata([context, tool, directory]) }
            Text(verbatim: command).font(.system(.footnote, design: .monospaced))
                .lineSpacing(2).textSelection(.enabled)
            if let risk { descriptionText(risk) }
        case .files(let paths, let write):
            if case .fileSystemAccessOutsideWorkspace = reason {
                heading(write ? Text("写入工作区外的文件") : Text("读取工作区外的文件"))
                metadata([context])
                Text(verbatim: paths.joined(separator: "\n"))
                    .font(.system(.footnote, design: .monospaced)).textSelection(.enabled)
            } else {
                heading(Text(reason.title))
                metadata([context, tool])
                fact(write ? "写入路径" : "读取路径", paths.joined(separator: "\n"))
            }
        case .network(let scope):
            heading(Text(reason.title))
            metadata([context])
            fact("网络范围", scope)
        case .send(let target, let text):
            heading(Text(reason.title))
            metadata([context, tool])
            fact("目标会话", target)
            fact("发送内容", text)
        case .forward(let target, let session, let turn, let message):
            heading(Text(reason.title))
            metadata([context, tool])
            fact("目标会话", target)
            fact("来源会话", session)
            fact("来源回合", turn)
            fact("转发消息编号", message)
        }
    }

    @ViewBuilder private func subjectDetails(_ subject: PendingAction.Subject?) -> some View {
        switch subject {
        case .command(let command, let directory, let call, let terminal):
            metadata([context, directory])
            commandPreview(command)
            if let call { fact("工具调用", call) }
            if let terminal { fact("终端", terminal) }
        case .tool(let call, let title):
            metadata([context])
            if let title { fact("工具", title) }
            fact("工具调用", call)
        case .other(let kind):
            metadata([context])
            fact("请求类型", kind)
        case nil: metadata([context])
        }
    }
}

private extension PendingAction.Reason {
    var title: LocalizedStringKey {
        switch self {
        case .sessionCommunication: "向其他会话发送消息"
        case .networkAccess: "访问网络"
        case .fileSystemAccessOutsideWorkspace: "访问工作区以外的文件"
        case .sandboxBypass: "允许在沙箱外执行吗？"
        case .riskyCommand: "允许执行有风险的命令吗？"
        }
    }
}

private extension PendingAction.Decision {
    var confirmationTitle: LocalizedStringKey {
        switch self {
        case .deny: "确认拒绝"
        case .allowOnce: "确认允许一次"
        case .cancel: "确认取消请求"
        }
    }

    var title: LocalizedStringKey {
        switch self {
        case .allowOnce: "允许一次"
        case .deny: "拒绝"
        case .cancel: "取消请求"
        }
    }
}

private extension PendingAction.PermissionOption.Kind {
    var title: LocalizedStringKey {
        switch self {
        case .allowOnce: "允许一次"
        case .allowAlways: "始终允许"
        case .rejectOnce: "仅拒绝这一次"
        case .rejectAlways: "始终拒绝"
        case .unknown: "外部智能体定义的选项"
        }
    }
}
#endif

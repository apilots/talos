#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct SessionQueueTray: View {
    let store: ConversationStore
    let ready: Bool
    var writable = true
    let dock: ActivityDock

    var body: some View {
        let showing = dock.binding(for: .queue)
        if ready, !store.queue.isEmpty {
            ActivityPill("排队中 · \(store.queue.count)", symbol: SessionIcons.queue, showing: showing)
                .accessibilityIdentifier("session.queue")
                .accessibilityHint("查看全部排队消息")
                .activityPopover(showing: showing) {
                    SessionQueuePanel(store: store, writable: writable) { dock.dismiss(.queue) }
                }
                .onDisappear { dock.dismiss(.queue) }
        }
    }
}

@MainActor
private struct SessionQueuePanel: View {
    let store: ConversationStore
    let writable: Bool
    let close: () -> Void
    @State private var target: QueuedInput?

    @State private var editing: QueuedInput?
    @State private var text = ""

    var body: some View {
        ActivityPanel(title: Text("排队消息"), close: close) {
            if let editing {
                editor(editing)
            } else {
                rows
            }
            if store.recalling { ProgressView("正在撤回…").font(.footnote) }
            if store.changingQueue { ProgressView() }
            if let error = store.actionFailure ?? store.followUpFailure {
                Text(LocalizedStringKey(error)).font(.footnote).foregroundStyle(TalosPalette.gold)
            }
        }
        .onChange(of: store.queue) { _, queue in
            if let target, !queue.contains(target) { self.target = nil }
        }
    }

    // Anchor actions to the selected row so opening the menu never shifts the queue.
    @ViewBuilder private func actions(_ item: QueuedInput) -> some View {
        HStack(spacing: 0) {
            if writable, store.supportsQueueActions, let index = store.queue.firstIndex(of: item) {
                if let turn = store.steerTurn(for: item) {
                    command("引导", name: "立即引导", symbol: "arrow.turn.up.right") {
                        change(item, .steer(turnID: turn))
                    }
                } else if store.canStartQueuedInput {
                    command("开始", name: "立即开始", symbol: "play.fill") { change(item, .start) }
                }
                command("编辑", name: "编辑消息", symbol: "pencil") { text = item.text; editing = item }
                if index > 0 {
                    let previous = store.queue[index - 1]
                    command("上移", name: "上移", symbol: "arrow.up") { change(item, .swap(previous)) }
                }
                if index + 1 < store.queue.count {
                    let next = store.queue[index + 1]
                    command("下移", name: "下移", symbol: "arrow.down") { change(item, .swap(next)) }
                }
            }
            Divider().frame(height: 16)
            command("撤回", name: "撤回消息", symbol: "arrow.uturn.backward") {
                Task { await store.recall(item) }
            }.foregroundStyle(.red)
        }
        .disabled(!writable || !store.canRecall)
        .buttonStyle(.plain)
        .padding(.horizontal, 2)
        .padding(.vertical, -5)
        .presentationCompactAdaptation(.popover)
    }

    private func command(_ title: LocalizedStringKey, name: LocalizedStringKey,
                         symbol: String, perform: @escaping () -> Void) -> some View {
        Button {
            target = nil
            perform()
        } label: {
            ViewThatFits(in: .horizontal) {
                Text(title).font(.subheadline).fixedSize()
                Image(systemName: symbol).font(.body)
            }
            .frame(width: 46, height: 44)
            .contentShape(Rectangle())
        }
        .accessibilityLabel(Text(name))
    }

    private func change(_ input: QueuedInput, _ action: UserQueueAction) {
        guard writable else { return }
        Task { _ = await store.changeQueue(input, action: action) }
    }

    private func editor(_ input: QueuedInput) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            TextField("编辑消息", text: $text, axis: .vertical)
                .textFieldStyle(.roundedBorder)
                .lineLimit(1...6)
                .disabled(store.changingQueue || !writable)
                .accessibilityIdentifier("session.queue.editor")
            if !store.queue.contains(input) {
                Text("队列已变更，请核对最新消息。").font(.footnote).foregroundStyle(TalosPalette.gold)
            }
            HStack {
                Button("取消") { editing = nil }.disabled(store.changingQueue)
                Spacer()
                Button("保存") {
                    let value = text.trimmingCharacters(in: .whitespacesAndNewlines)
                    Task {
                        if await store.changeQueue(input, action: .edit(value)) { editing = nil }
                    }
                }
                .foregroundStyle(TalosPalette.blue)
                .disabled(!writable || !store.canRecall || !store.queue.contains(input) || text == input.text)
            }
            .buttonStyle(.bordered)
            .frame(minHeight: 44)
        }
    }

    private var rows: some View {
        ForEach(Array(store.queue.enumerated()), id: \.element.id) { index, item in
            if index > 0 { Divider() }
            Button { target = item } label: {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(verbatim: "\(index + 1).").monospacedDigit().foregroundStyle(TalosPalette.muted)
                    message(item).multilineTextAlignment(.leading)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if writable {
                        Image(systemName: "ellipsis")
                            .foregroundStyle(TalosPalette.dim)
                            .frame(width: 32, height: 24)
                            .popover(isPresented: Binding(
                                get: { target == item },
                                set: { if !$0 && target == item { target = nil } }
                            ), attachmentAnchor: .point(.top), arrowEdge: .bottom) {
                                actions(item)
                            }
                            .accessibilityHidden(true)
                    }
                }
                .font(.subheadline)
                .padding(.vertical, 10)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .disabled(!writable || !store.canRecall)
            .accessibilityIdentifier("session.queue.item")
            .accessibilityHint("查看消息操作")
        }
    }

    private func message(_ item: QueuedInput) -> Text {
        item.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? Text("［文件］") : Text(verbatim: item.text)
    }
}
#endif

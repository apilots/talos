import Foundation
import Observation
import TalosModels

@MainActor @Observable
final class SteeringActions {
    private(set) var withdrawing = Set<String>()
    private(set) var feedback: String?
    private var requests = [String: String]()

    func reconcile(_ snapshot: SessionSnapshot) {
        guard !requests.isEmpty else { return }
        let pending = snapshot.activeSteerIDs
        requests = requests.filter { pending.contains($0.key) }
    }

    func withdraw(_ message: SessionMessage, in store: ConversationStore) async {
        guard let session = store.sessionID, let turn = message.turnID,
              store.child == nil, store.project?.available != false, store.scope.drafts.isCurrent,
              store.snapshot?.activeTurnID == turn, case .pending(let id) = message.steering,
              store.snapshot?.messages.contains(message) == true,
              let service = store.scope.service as? any SteeringServing,
              withdrawing.insert(message.id).inserted else { return }
        defer { withdrawing.remove(message.id) }
        let generation = store.snapshot?.historyGeneration
        let request = requests[message.id] ?? UUID().uuidString.lowercased()
        requests[message.id] = request
        feedback = nil
        let result: String
        do {
            let outcome = try await service.withdrawInput(sessionID: session, turnID: turn, messageID: id, requestID: request)
            switch outcome {
            case .alreadyDelivered: result = "消息已送达，无法撤回"
            case .turnEnded: result = "未送达，本轮已结束"
            case .withdrawn, .alreadyWithdrawn: result = "消息已撤回"
            }
        } catch {
            result = store.scope.explain(error, fallback: "未能确认撤回结果，请检查会话后重试。")
        }
        guard store.scope.drafts.isCurrent, store.sessionID == session,
              generation == store.snapshot?.historyGeneration else { return }
        feedback = result
        // An event may have won the race. Never rewrite or resubmit a stale row.
        if store.snapshot?.activeSteerIDs.contains(message.id) == true { store.refresh() }
    }

    func dismiss() async {
        do { try await Task.sleep(for: .milliseconds(3200)) } catch { return }
        feedback = nil
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

struct SteeringFeedback: View {
    let actions: SteeringActions

    var body: some View {
        if let text = actions.feedback {
            Text(LocalizedStringKey(text)).font(.footnote)
                .task(id: text) {
                    AccessibilityNotification.Announcement(String(localized: String.LocalizationValue(text))).post()
                    await actions.dismiss()
                }
        }
    }
}

struct SteeringIndicator: View {
    let store: ConversationStore
    let message: SessionMessage

    var body: some View {
        let busy = store.steering.withdrawing.contains(message.id)
        HStack(spacing: 6) {
            Image(systemName: "arrow.turn.down.right").accessibilityHidden(true)
            if message.steering == .undelivered {
                Text("未送达，本轮已结束")
            } else {
                Text(busy ? "正在撤回…" : "等待下一轮模型调用")
                if store.child == nil, store.project?.available != false, store.scope.service is any SteeringServing {
                    Menu {
                        Button {
                            Task { await store.steering.withdraw(message, in: store) }
                        } label: {
                            Label("撤回此消息", systemImage: "arrow.uturn.backward")
                        }
                    } label: {
                        Image(systemName: "ellipsis").frame(width: 44, height: 44).contentShape(Rectangle())
                    }
                    .disabled(busy)
                    .accessibilityIdentifier("session.steered")
                    .accessibilityLabel(Text("消息操作") + Text(verbatim: " · " + message.text.prefix(70)))
                }
            }
        }
        .font(.caption.weight(.medium))
        .foregroundStyle(TalosPalette.muted)
    }
}
#endif

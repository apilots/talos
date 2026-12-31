import ApprovalsFeature
import Observation
import TalosModels

/// Work sessions expose their summary and redacted active turn only.
@MainActor @Observable
final class TeamWorkStore {
    let context: TeamChatContext
    let sessionID: String
    let approval = ApprovalStore()
    private(set) var summary: SessionSummary?
    private(set) var running: Bool?
    private(set) var waiting = false
    private(set) var failure: String?
    private(set) var revision = 0
    private(set) var reconnecting = false
    var pollDelay: Duration? {
        if reconnecting { return .seconds(5) }
        return running.map { .seconds($0 ? 3 : 12) }
    }

    init(context: TeamChatContext, sessionID: String, summary: SessionSummary? = nil) {
        self.context = context
        self.sessionID = sessionID
        self.summary = summary?.id == sessionID ? summary : nil
    }

    func refresh() {
        running = nil
        waiting = false
        revision += 1
    }

    func update() async {
        let generation = revision
        func current() -> Bool {
            generation == revision && context.scope.drafts.isCurrent && !Task.isCancelled
        }
        guard current(), let service = context.service else { return }
        do {
            if summary == nil || running == nil {
                let row = try await service.agentWorkSession(agentID: context.member.id, sessionID: sessionID)
                guard current() else { return }
                guard row.id == sessionID else { throw ServiceError.invalidResponse }
                summary = row
            }
            let snapshot = try await service.agentWorkSnapshot(sessionID: sessionID)
            guard current() else { return }
            if snapshot.activeTurnID == nil, summary?.hasActiveTurn == true {
                let row = try await service.agentWorkSession(agentID: context.member.id, sessionID: sessionID)
                guard current() else { return }
                guard row.id == sessionID else { throw ServiceError.invalidResponse }
                summary = row
            }
            approval.reconcile(snapshot, sessionID: sessionID)
            running = snapshot.activeTurnID != nil
            waiting = snapshot.waitingForInput && !approval.acknowledged
            reconnecting = false
            failure = nil
        } catch {
            guard current() else { return }
            running = nil
            waiting = false
            reconnecting = SessionScope.interruptedConnection(error)
            if reconnecting {
                failure = "网络连接中断，请稍后重试。"
                return
            }
            if error as? ServiceError == .forbidden { summary = nil }
            failure = context.scope.explain(error, fallback: "状态刷新失败，请下拉重试。")
        }
    }

    func respond(to action: PendingAction, with response: ActionResponse) async {
        guard running == true, waiting, action.sessionID == sessionID, context.scope.drafts.isCurrent else { return }
        if await approval.submit(action, response: response, service: context.scope.service) {
            if let error = approval.error { _ = context.scope.explain(error, fallback: "") }
            refresh()
        }
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

@MainActor
struct TeamChatWorkDetail: View {
    @State private var store: TeamWorkStore
    @State private var submission: Task<Void, Never>?
    @Environment(\.sessionReady) private var ready
    @Environment(\.scenePhase) private var phase

    init(context: TeamChatContext, sessionID: String, summary: SessionSummary? = nil) {
        _store = State(initialValue: TeamWorkStore(context: context, sessionID: sessionID, summary: summary))
    }

    var body: some View {
        let active = ready && phase != .background
        let context = store.context
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                HStack {
                    TeamMemberLabel(member: context.member, live: store.reconnecting ? .retrying :
                                    store.waiting ? .waiting : store.running == true ? .working : .idle)
                    Spacer()
                    if let running = store.running {
                        Text(store.waiting ? "待确认" : running ? "执行中" : "空闲")
                            .font(.footnote).foregroundStyle(store.waiting ? TalosPalette.gold : TalosPalette.dim)
                            .accessibilityIdentifier("team.chat.task.status")
                    }
                }
                Text(verbatim: context.team.name + " · " + context.scope.computerName)
                    .font(.footnote).foregroundStyle(TalosPalette.muted)
                if let row = store.summary {
                    Group {
                        if row.title.isEmpty { Text("任务详情") } else { Text(verbatim: row.title) }
                    }
                    .font(.title2.weight(.semibold)).accessibilityIdentifier("team.chat.task.title")
                    Text(row.lastActivity, format: .dateTime.year().month().day().hour().minute())
                        .font(.footnote).foregroundStyle(TalosPalette.dim)
                }
                if let failure = store.failure {
                    Button(LocalizedStringKey(failure)) { store.refresh() }
                } else if store.running == nil {
                    ProgressView()
                } else if active, let action = store.approval.current {
                    if store.approval.acknowledged {
                        Text("已提交，等待电脑更新。").font(.footnote)
                    } else {
                        if store.approval.error != nil {
                            Text("提交结果未确认，已尝试刷新，请核对后再决定。").font(.footnote).foregroundStyle(.orange)
                        }
                        PendingActionView(action: action, submitting: store.approval.submitting,
                                          context: context.scope.computerName) { response in
                            guard active, submission == nil else { return }
                            submission = Task {
                                defer { submission = nil }
                                await store.respond(to: action, with: response)
                            }
                        }
                        .disabled(!active)
                        .accessibilityElement(children: .contain)
                        .accessibilityIdentifier("team.chat.task.decision")
                    }
                } else if store.waiting {
                    Text("请在电脑上处理此请求。").font(.footnote)
                }
                NavigationLink { TeamChatView(context: context) } label: {
                    Label("与 \(context.member.name) 单独对话", systemImage: "message").frame(minHeight: 44)
                }.accessibilityIdentifier("team.chat.task.owner")
            }
            .frame(maxWidth: .infinity, alignment: .leading).padding(20)
        }
        .navigationTitle("任务详情").navigationBarTitleDisplayMode(.inline)
        .background(TalosPalette.base.ignoresSafeArea())
        .refreshable { store.refresh() }
        .task(id: active ? store.revision : nil) {
            guard active else { submission?.cancel(); store.refresh(); return }
            repeat {
                await store.update()
                guard let delay = store.pollDelay else { return }
                do { try await Task.sleep(for: delay) } catch { return }
            } while !Task.isCancelled
        }
        .onDisappear { submission?.cancel() }
    }
}
#endif

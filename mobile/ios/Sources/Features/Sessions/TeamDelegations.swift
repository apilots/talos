import Foundation
import Observation
import TalosModels

@Observable @MainActor
final class TeamDelegations {
    var progress = TeamProgress()
    enum Stop: Equatable {
        case branch(AgentDelegation)
        case request(String)
    }

    private(set) var cancelling: Stop?
    private(set) var stopFailure: String?
    private(set) var failure: String?
    private(set) var revision = 0

    func reset() {
        revision += 1
        cancelling = nil
        stopFailure = nil
        failure = nil
        progress = TeamProgress()
    }

    func retry() {
        guard cancelling == nil else { return }
        revision += 1
    }

    func poll(_ context: TeamChatContext, keepPolling: Bool) async {
        guard let id = context.member.conversationSessionID, let service = context.service else { return }
        let token = revision
        while !Task.isCancelled && context.scope.drafts.isCurrent && revision == token && cancelling == nil {
            let result = await read(service, sessionID: id)
            guard receive(result, in: context, revision: token) else { return }
            guard let delay = pollDelay(keepPolling: keepPolling) else { return }
            do { try await Task.sleep(for: delay) } catch { return }
        }
    }

    private func read(_ service: any AgentTeamServing, sessionID: String) async -> Result<AgentDelegationSnapshot, Error> {
        do { return .success(try await service.agentDelegationSnapshot(sessionID: sessionID)) }
        catch { return .failure(error) }
    }

    // Match the Android cadence. A handoff may precede the first visible branch.
    func pollDelay(keepPolling: Bool) -> Duration? {
        if failure != nil { return .seconds(5) }
        if !progress.items.isEmpty { return .seconds(2) }
        return keepPolling ? .seconds(5) : nil
    }

    func receive(_ result: Result<AgentDelegationSnapshot, Error>, in context: TeamChatContext,
                 revision token: Int) -> Bool {
        guard !Task.isCancelled, context.scope.drafts.isCurrent, revision == token, cancelling == nil else { return false }
        switch result {
        case .success(let snapshot):
            progress.apply(snapshot, primary: context.member.id)
            failure = nil
            return true
        case .failure(let error):
            if SessionScope.interruptedConnection(error) {
                failure = "连接已中断，请刷新会话。"
                return true
            }
            failure = context.scope.explain(error, fallback: "无法读取委派任务，请重试。")
            progress.apply(.init(items: []), primary: context.member.id)
            return false
        }
    }

    func cancel(_ target: Stop, in context: TeamChatContext, open: Set<String> = []) async {
        guard cancelling == nil, context.scope.drafts.isCurrent,
              let id = context.member.conversationSessionID, let service = context.service else { return }
        switch target {
        case .branch(let item):
            guard progress.items.contains(item) else { return }
        case .request(let request):
            guard !request.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                  open.contains(request) || progress.items.contains(where: { $0.requestID == request }) else { return }
        }
        // Invalidate even reads that finish after the cancellation response has been applied.
        revision += 1
        let token = revision
        cancelling = target
        stopFailure = nil
        defer { if revision == token { cancelling = nil } }
        let result: Result<AgentDelegationSnapshot, Error>
        do {
            switch target {
            case .branch(let item):
                result = .success(try await service.cancelDelegationSnapshot(sessionID: id, id: item.id))
            case .request(let request):
                try await service.interruptRequest(sessionID: id, requestID: request)
                guard revision == token, context.scope.drafts.isCurrent else { return }
                result = await read(service, sessionID: id)
            }
        } catch {
            guard revision == token, context.scope.drafts.isCurrent else { return }
            let message = "无法确认是否已停止，请检查任务状态。"
            stopFailure = SessionScope.interruptedConnection(error) ? message : context.scope.explain(error, fallback: message)
            // An unconfirmed cleanup may still have stopped some branches.
            result = await read(service, sessionID: id)
        }
        guard revision == token else { return }
        cancelling = nil
        _ = receive(result, in: context, revision: token)
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

// Navigation can keep the thread mounted or suspend its tasks. Only the visible route drives the shared state.
@MainActor
struct TeamDelegationObserver: ViewModifier {
    let context: TeamChatContext
    let delegations: TeamDelegations
    let enabled: Bool
    let keepPolling: Bool
    @Environment(\.scenePhase) private var phase
    @Environment(\.sessionReady) private var ready

    func body(content: Content) -> some View {
        let active = enabled && ready && phase == .active
        let poll = active && delegations.cancelling == nil
        let expiration = active ? delegations.progress.nextExpiration : nil
        content
            .task(id: poll ? [delegations.revision, keepPolling ? 1 : 0] : nil) {
                if poll { await delegations.poll(context, keepPolling: keepPolling) }
            }
            .task(id: expiration) {
                guard let expiration else { return }
                do { try await Task.sleep(for: .seconds(max(0, expiration.timeIntervalSinceNow))) } catch { return }
                delegations.progress.expire(at: .now)
            }
            .onChange(of: ready && phase != .background) {
                if enabled && (!ready || phase == .background) { delegations.reset() }
            }
    }
}
#endif

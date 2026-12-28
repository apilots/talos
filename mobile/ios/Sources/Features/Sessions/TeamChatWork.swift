#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI
import AutomationFeature

@MainActor
struct TeamChatWork: View {
    let context: TeamChatContext
    @Environment(\.sessionReady) private var ready
    @State private var rows: [SessionSummary] = []
    @State private var cursor: String?
    @State private var failure: String?
    @State private var loading = false
    @State private var pages = 1
    @State private var revision = 0
    @State private var waiting = Set<String>()

    var body: some View {
        List {
            ForEach(rows) { session in
                NavigationLink {
                    TeamChatWorkDetail(context: context, sessionID: session.id, summary: session)
                } label: {
                    VStack(alignment: .leading, spacing: 5) {
                        if session.title.isEmpty { Text("任务详情") }
                        else { Text(verbatim: session.title).lineLimit(2) }
                        HStack {
                            Text(session.lastActivity, format: .dateTime.month().day().hour().minute())
                            Text(waiting.contains(session.id) ? "待确认" : session.hasActiveTurn ? "执行中" : "空闲")
                        }.foregroundStyle(.secondary).font(.footnote)
                    }.padding(.vertical, 6)
                }.accessibilityIdentifier("team.chat.task.\(session.id)")
            }
            if !ready { Text("等待重新连接…") }
            else if loading { ProgressView() }
            else if let failure {
                Button(LocalizedStringKey(failure)) { revision += 1 }
            } else if cursor != nil {
                Button("加载更多") { pages += 1; revision += 1 }
            } else if rows.isEmpty { Text("暂无工作记录。").foregroundStyle(.secondary) }
        }
        .navigationTitle("工作记录")
        .task(id: ready ? revision : nil) {
            guard ready else { return }
            repeat {
                await load()
                guard failure == nil else { return }
                do { try await Task.sleep(for: .seconds(rows.contains(where: \.hasActiveTurn) ? 4 : 15)) }
                catch { return }
            } while !Task.isCancelled
        }
        .refreshable { revision += 1 }
    }

    private func load() async {
        guard ready, let service = context.service, context.scope.drafts.isCurrent else { return }
        let generation = revision
        func current() -> Bool { !Task.isCancelled && context.scope.drafts.isCurrent && generation == revision }
        loading = rows.isEmpty || cursor != nil && pages > 1
        defer { if generation == revision { loading = false } }
        do {
            var after: String?
            var seen = Set<String>()
            var visited = Set<String>()
            var result = [SessionSummary]()
            for _ in 0..<pages {
                let page = try await service.agentWork(agentID: context.member.id, cursor: after)
                guard current() else { return }
                result += page.sessions.filter { seen.insert($0.id).inserted }
                guard let next = page.nextCursor else { after = nil; break }
                guard !next.isEmpty, visited.insert(next).inserted else { throw ServiceError.invalidResponse }
                after = next
            }
            var pending = Set<String>()
            if let primary = context.member.conversationSessionID, result.contains(where: \.hasActiveTurn) {
                let branches = try await service.agentDelegations(sessionID: primary)
                guard current() else { return }
                pending = Set(branches.flatMap(\.waitingSessionIDs))
            }
            rows = result
            waiting = pending
            cursor = after
            failure = nil
        } catch {
            guard current() else { return }
            if error as? ServiceError == .forbidden { rows = [] }
            failure = context.scope.explain(error, fallback: "无法读取工作记录，请重试。")
        }
    }
}

@MainActor
struct TeamChatRoutines: View {
    let context: TeamChatContext
    let established: Bool
    @Environment(\.sessionReady) private var ready

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                TeamMemberLabel(member: context.member)
                if established, let id = context.member.conversationSessionID {
                    SessionRoutines(service: context.scope.service, sessionID: id,
                                    computer: context.scope.computerName, ready: ready)
                } else {
                    Text("暂无任务").foregroundStyle(.secondary)
                }
            }.padding(20).frame(maxWidth: .infinity, alignment: .leading)
        }.navigationTitle("例行任务")
    }
}
#endif

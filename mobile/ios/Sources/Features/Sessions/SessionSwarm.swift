#if os(iOS)
import ExecutionFeature
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct SwarmTray: View {
    let service: any SessionServing
    let sessionID: String
    let ready: Bool
    let running: Bool
    var readOnly = false
    @Bindable var dock: ActivityDock
    @Binding var showingHistory: Bool
    @State private var historyBoardID: String?
    @State private var store = SwarmStore()

    private struct ObservationKey: Equatable {
        let id: String
        let running: Bool
        let refresh: Int
        let history: Bool
    }

    var body: some View {
        let tasks = store.tasks
        let showing = dock.binding(for: .swarm)
        HStack(spacing: 0) {
            if ready, let reader = service as? any SwarmReading, !tasks.isEmpty,
               showing.wrappedValue || tasks.contains(where: { $0.status.isLive }) {
                ActivityPill("Swarm", symbol: SessionIcons.swarm, showing: showing)
                    .accessibilityIdentifier("session.swarm")
                    .activityPopover(showing: showing) {
                        SwarmPanel(service: reader, controller: readOnly ? nil : reader as? any SwarmControlling,
                                   sessionID: sessionID, store: store, boardID: $dock.swarmBoardTaskID) {
                            dock.dismiss(.swarm)
                        }
                    }
            }
        }
        .sheet(isPresented: $showingHistory, onDismiss: { historyBoardID = nil }) {
            if let reader = service as? any SwarmReading {
                SwarmPanel(service: reader, controller: readOnly ? nil : reader as? any SwarmControlling,
                           sessionID: sessionID, store: store, boardID: $historyBoardID) {
                    showingHistory = false
                }
                .environment(\.activitySheet, true)
                .presentationDetents(store.tasks.isEmpty ? [.height(160)] : [.medium, .large])
                .presentationBackground(TalosPalette.panel)
            }
        }
        .task(id: ready ? ObservationKey(id: sessionID, running: running, refresh: store.refresh, history: showingHistory) : nil) {
            guard ready, let reader = service as? any SwarmReading else { clear(); return }
            repeat {
                await store.load(reader, sessionID: sessionID)
                guard !Task.isCancelled else { return }
                if store.tasks.isEmpty { dock.dismiss(.swarm) }
                let live = store.tasks.contains { $0.status.isLive }
                guard running || live else { return }
                try? await Task.sleep(for: .seconds(live ? 3 : 8))
            } while !Task.isCancelled
        }
        .onChange(of: sessionID) { clear() }
        .onDisappear { clear() }
    }

    private func clear() {
        showingHistory = false
        store.reset()
        dock.dismiss(.swarm)
    }
}

@MainActor
private struct SwarmPanel: View {
    let service: any SwarmReading
    let controller: (any SwarmControlling)?
    let sessionID: String
    let store: SwarmStore
    @Binding var boardID: String?
    let close: () -> Void
    @State private var selected: String?
    @State private var editing: SessionSwarm?

    var body: some View {
        let task = store.selected(selected)
        if let board = store.tasks.first(where: { $0.id == boardID }) {
            ActivityPanel(title: Text("Swarm 看板"), back: { boardID = nil }, close: close) {
                SwarmBoardView(service: service, sessionID: sessionID, task: board)
                    .id(board.id)
            }
        } else {
            overview(task)
                .sheet(item: $editing) { source in
                    SwarmEditor(source: source, plan: source.plan, store: store) { plan in
                        submit(.edit(plan), task: source)
                    }
                }
                .onChange(of: task) {
                    if task?.id != editing?.id || task?.revision != editing?.revision || task?.status != .pendingConfirmation {
                        editing = nil
                    }
                }
                .onChange(of: controller == nil) { if controller == nil { editing = nil } }
        }
    }

    // Preserve custom warnings from the Computer without interpreting markup.
    private func costNotice(_ value: String) -> Text {
        guard value == "Each member runs a separate Turn using the source Session's provider and workspace. Members run one at a time and may incur model and tool costs." else {
            return Text(verbatim: value)
        }
        return Text("成员依次执行，各自使用原会话的服务商和工作区，可能产生模型和工具费用。")
    }

    private func overview(_ task: SessionSwarm?) -> some View {
        ActivityPanel(title: Text("Swarm"), close: close) {
            if task == nil {
                if store.stale {
                    Button("重试") { Task { await store.load(service, sessionID: sessionID) } }
                } else if store.loaded {
                    Text("暂无 Swarm 任务").foregroundStyle(TalosPalette.muted).padding(.vertical)
                } else { ProgressView().frame(maxWidth: .infinity) }
            }
            if let task {
                if store.tasks.count > 1 {
                    Menu {
                        ForEach(store.tasks) { item in
                            Button { selected = item.id } label: {
                                Text(verbatim: item.objective)
                                Text(item.status.title)
                            }
                        }
                    } label: {
                        Label("切换 Swarm 任务", systemImage: "chevron.up.chevron.down")
                            .foregroundStyle(TalosPalette.blue).frame(minHeight: 44)
                    }
                }
                VStack(alignment: .leading, spacing: 9) {
                    Text(verbatim: task.objective).font(.callout.weight(.medium))
                    HStack {
                        Text(task.status.title).foregroundStyle(TalosPalette.blue)
                        Spacer()
                        if !task.progress.isEmpty {
                            let completed = task.progress.filter { $0.state == .completed }.count
                            Text(verbatim: "\(completed) / \(task.plan.members.count)")
                                .monospacedDigit().foregroundStyle(TalosPalette.muted)
                        }
                    }
                    if task.status == .pendingConfirmation {
                        costNotice(task.plan.costWarning).foregroundStyle(TalosPalette.gold)
                    }
                    if task.status.isLive, controller != nil {
                        controls(task)
                    }
                    if task.latestSeq > 0 {
                        Button { boardID = task.id } label: {
                            HStack {
                                Label("Swarm 看板", systemImage: "text.bubble")
                                Spacer()
                                Text(verbatim: String(task.latestSeq))
                                Image(systemName: "chevron.right").font(.caption)
                            }
                            .foregroundStyle(TalosPalette.blue)
                            .frame(minHeight: 44)
                            .contentShape(Rectangle())
                        }.accessibilityIdentifier("session.swarm.board")
                    }
                    ForEach(task.plan.members) { member in
                        let state = task.progress.first { $0.memberId == member.id }?.state
                        Divider()
                        DisclosureGroup {
                            Text(verbatim: member.responsibility)
                                .foregroundStyle(TalosPalette.dim).padding(.vertical, 6)
                        } label: {
                            HStack {
                                Text(verbatim: member.name).fontWeight(.medium)
                                Text(member.role.title).foregroundStyle(TalosPalette.muted)
                                Spacer()
                                if let state {
                                    Text(state.title)
                                        .foregroundStyle(state == .completed ? TalosPalette.mint :
                                            state == .running ? TalosPalette.blue : TalosPalette.dim)
                                }
                            }.frame(minHeight: 44)
                        }
                    }
                    if !task.plan.successCriteria.isEmpty {
                        Divider()
                        DisclosureGroup("完成标准") {
                            Text(verbatim: task.plan.successCriteria.joined(separator: "\n"))
                                .foregroundStyle(TalosPalette.dim).padding(.vertical, 6)
                        }.frame(minHeight: 44)
                    }
                }.font(.subheadline).tint(TalosPalette.muted)
            }
        }
    }

    private func submit(_ action: SessionSwarm.Action, task: SessionSwarm) {
        guard let controller else { return }
        selected = task.id
        Task { await store.decide(action, task: task, service: controller, sessionID: sessionID) }
    }

    @ViewBuilder
    private func controls(_ task: SessionSwarm) -> some View {
        SwarmFeedback(store: store, taskID: task.id)
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 16) { actions(task) }.fixedSize(horizontal: true, vertical: false)
            VStack(alignment: .leading) { actions(task) }
        }
        .disabled(store.submitting || store.stale)
    }

    @ViewBuilder
    private func actions(_ task: SessionSwarm) -> some View {
        if task.status == .pendingConfirmation {
            Button("确认方案") { submit(.confirm, task: task) }
                .buttonStyle(.borderedProminent).tint(TalosPalette.blue)
                .foregroundStyle(TalosPalette.base).frame(minHeight: 44)
                .accessibilityIdentifier("session.swarm.confirm")
            Button("修改方案") { editing = task }
                .foregroundStyle(TalosPalette.blue).frame(minHeight: 44)
                .accessibilityIdentifier("session.swarm.edit")
        }
        Button(task.status == .cancelling ? "重试取消" : "取消执行") { submit(.cancel, task: task) }
            .foregroundStyle(.red).frame(minHeight: 44)
            .accessibilityIdentifier("session.swarm.cancel")
    }
}

private struct SwarmFeedback: View {
    let store: SwarmStore
    let taskID: String

    var body: some View {
        if store.submitting {
            ProgressView()
        } else if store.stale {
            Text("正在重新获取 Swarm 状态…").foregroundStyle(TalosPalette.gold)
        } else if store.failure == taskID {
            Text("操作未确认，请检查任务状态后重试。").foregroundStyle(TalosPalette.gold)
        }
    }
}

@MainActor
private struct SwarmEditor: View {
    let source: SessionSwarm
    @State var plan: SessionSwarm.Plan
    let store: SwarmStore
    let save: (SessionSwarm.Plan) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                SwarmFeedback(store: store, taskID: source.id)
                Section("成员职责") {
                    ForEach(plan.members.indices, id: \.self) { index in
                        VStack(alignment: .leading) {
                            Text(verbatim: plan.members[index].name).font(.subheadline.weight(.medium))
                            TextField("成员职责", text: $plan.members[index].responsibility, axis: .vertical)
                                .accessibilityIdentifier("session.swarm.responsibility.\(index)")
                        }
                    }
                }
                Section("完成标准") {
                    ForEach(plan.successCriteria.indices, id: \.self) { index in
                        TextField("完成标准", text: $plan.successCriteria[index], axis: .vertical)
                            .accessibilityIdentifier("session.swarm.criterion.\(index)")
                    }
                }
                if !plan.hasValidText {
                    Text("每项内容不能为空，且不能超过 4096 字节。").foregroundStyle(TalosPalette.gold)
                }
            }
            .disabled(store.submitting)
            .navigationTitle("修改方案")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }.disabled(store.submitting)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("保存") { save(plan) }
                        .accessibilityIdentifier("session.swarm.save")
                        .disabled(store.submitting || store.stale || plan == source.plan || !plan.hasValidText)
                }
            }
        }
        .interactiveDismissDisabled(store.submitting)
    }
}

@MainActor
private struct SwarmBoardView: View {
    let service: any SwarmReading
    let sessionID: String
    let task: SessionSwarm
    @State private var posts: [SwarmBoard.Post] = []
    @State private var hasMore = false
    @State private var loading = false
    @State private var failed = false
    @State private var revision = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            if loading {
                ProgressView()
            } else if failed || hasMore {
                Button(failed ? "重试" : "加载更早的消息") { revision += 1 }
                    .foregroundStyle(TalosPalette.blue).frame(minHeight: 44)
            }
            ForEach(posts) { post in
                let sender = task.plan.members.first {
                    post.sender == "member/" + $0.id || post.sender == $0.id
                }?.name ?? post.sender
                Divider()
                Text(verbatim: sender).font(.footnote.weight(.medium)).foregroundStyle(TalosPalette.mint)
                AssistantMarkdown(post.body).equatable()
                    .accessibilityIdentifier("session.swarm.post")
            }
        }
        .task(id: LoadKey(latest: task.latestSeq, revision: revision)) {
            loading = true
            defer { if !Task.isCancelled { loading = false } }
            do {
                let paging = posts.last?.seq == task.latestSeq
                let page = try await service.swarmBoard(sessionID: sessionID, taskID: task.id,
                                                        before: paging ? posts.first?.seq : nil)
                guard !Task.isCancelled else { return }
                failed = false
                if paging {
                    posts.insert(contentsOf: page.posts, at: 0)
                    hasMore = page.hasMore
                } else if let last = posts.last, page.posts.contains(where: { $0.id == last.id }) {
                    posts += page.posts.filter { $0.seq > last.seq }
                } else {
                    posts = page.posts
                    hasMore = page.hasMore
                }
            } catch {
                if !Task.isCancelled { failed = true }
            }
        }
    }

    private struct LoadKey: Hashable {
        let latest: UInt64
        let revision: Int
    }
}

private extension SessionSwarm.Status {
    var title: LocalizedStringKey {
        switch self {
        case .pendingConfirmation: "等待确认方案"
        case .active: "进行中"
        case .cancelling: "正在取消"
        case .cancelled: "已取消"
        case .completed: "已完成"
        case .failed: "失败"
        }
    }
}

private extension SessionSwarm.Member.Role {
    var title: LocalizedStringKey {
        switch self {
        case .worker: "执行"
        case .verifier: "验证"
        case .integrator: "整合"
        }
    }
}

private extension SessionSwarm.Progress.State {
    var title: LocalizedStringKey {
        switch self {
        case .pending: "等待中"
        case .running: "进行中"
        case .completed: "已完成"
        case .failed: "失败"
        }
    }
}
#endif

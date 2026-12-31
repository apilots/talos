#if os(iOS)
import TalosModels
import SwiftUI
import TalosUI

@MainActor
package struct AutomationTray: View {
    private let store: AutomationStore
    private let running: Bool
    private let revision: Int
    private let computer: String
    private let ready: Bool
    private let readOnly: Bool
    private let dock: ActivityDock

    private struct ObservationKey: Equatable {
        let running: Bool
        let revision: Int
    }

    package init(store: AutomationStore, running: Bool, ready: Bool, readOnly: Bool, revision: Int,
                 computer: String = "", dock: ActivityDock) {
        self.dock = dock
        self.computer = computer
        self.revision = revision
        self.store = store
        self.running = running
        self.ready = ready
        self.readOnly = readOnly
    }

    package var body: some View {
        let goals = store.tasks.filter { if case .goal = $0 { true } else { false } }
        let loops = store.tasks.filter { if case .loop = $0 { true } else { false } }
        HStack(spacing: 6) {
            if let goal = goals.first {
                pill(goal.title, symbol: goal.symbol, kind: .goal, tasks: goals)
            }
            if let loop = loops.first {
                pill(loops.count == 1 ? loop.title : "\(loops.count) 个 Loop",
                     symbol: loop.symbol, kind: .loop, tasks: loops)
            }
            if store.tasks.isEmpty, store.failure != nil || store.notice != nil {
                pill(store.failure != nil ? "自动化 · 刷新失败" : "自动化 · 查看结果",
                     symbol: "exclamationmark.circle", kind: .automation, tasks: [])
            }
        }
        .onChange(of: store.failure == nil && store.notice == nil) {
            if store.failure == nil && store.notice == nil { dock.dismiss(.automation) }
        }
        .onChange(of: goals.isEmpty) { if goals.isEmpty { dock.dismiss(.goal) } }
        .onChange(of: loops.isEmpty) { if loops.isEmpty { dock.dismiss(.loop) } }
        .task(id: ready ? ObservationKey(running: running, revision: revision) : nil) {
            if ready { await store.observe(running: running) }
        }
        .onChange(of: readOnly) { _, value in
            if value { store.suspend() }
        }
        .onChange(of: ready) { _, value in
            if !value { dock.selected = nil; store.suspend() }
        }
        .onDisappear { store.suspend() }
    }

    private func pill(_ title: LocalizedStringKey, symbol: String, kind: ActivityDock.Kind,
                      tasks: [AutomationTask]) -> some View {
        let showing = dock.binding(for: kind)
        return ActivityPill(title, symbol: symbol, showing: showing)
            .accessibilityIdentifier("session.\(kind)")
            .activityPopover(showing: showing) {
                AutomationPanel(tasks: tasks, computer: computer, selectedID: nil, store: store,
                                readOnly: readOnly, close: { dock.dismiss(kind) })
            }
    }
}

@MainActor
package struct AutomationList<Destination: View>: View {
    private let ready: Bool
    private let computer: String
    private let destination: (String) -> Destination
    @State private var store: AutomationStore
    private let maintenance: (any MaintenanceServing)?
    @State private var tab = 0
    @State private var selection: AutomationTask?
    @State private var pendingSource: String?
    @State private var sourceID: String?
    @Environment(\.scenePhase) private var phase

    package init(service: any AutomationServing, ready: Bool, computer: String = "",
                 @ViewBuilder destination: @escaping (String) -> Destination) {
        self.ready = ready
        self.computer = computer
        self.destination = destination
        maintenance = service as? any MaintenanceServing
        _store = State(initialValue: AutomationStore(service: service))
    }

    package var body: some View {
        let available = ready && phase != .background
        VStack(spacing: 0) {
            Picker("任务状态", selection: $tab) {
                Text("未结束").tag(0)
                Text("已结束").tag(1)
                if maintenance != nil { Text("内置任务").tag(2) }
            }
            .pickerStyle(.segmented)
            .disabled(store.pending != nil)
            .padding(.horizontal, 21).padding(.vertical, 8)
            if tab == 2, let maintenance {
                List {
                    MaintenanceView(service: maintenance, computer: computer, ready: available)
                }.listStyle(.plain).scrollContentBackground(.hidden)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        Text("会话任务").font(.footnote.weight(.medium)).foregroundStyle(TalosPalette.muted)
                            .padding(.top, 20).padding(.bottom, 7)
                        TaskSections(store: store, ready: available, selection: $selection) { sessionID in
                            NavigationLink { destination(sessionID) } label: {
                                Label("打开来源会话", systemImage: "message").frame(minHeight: 44)
                            }.disabled(!available)
                        }
                        if store.more {
                            Button("加载更多") { Task { await store.loadMore() } }
                                .frame(minHeight: 44)
                                .disabled(!available || store.loading || !store.canControl)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 21)
                }
            }
        }
        .background(TalosPalette.base)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 2) {
                    Text("自动化").font(.headline)
                    if !computer.isEmpty {
                        HStack(spacing: 5) {
                            Circle().fill(ready ? TalosPalette.green : TalosPalette.muted)
                                .frame(width: 6, height: 6).accessibilityHidden(true)
                            Text(verbatim: computer).font(.caption).foregroundStyle(TalosPalette.muted).lineLimit(1)
                        }
                    }
                }
            }
        }
        .refreshable { if available && tab != 2 { await store.reload() } }
        .task(id: available ? tab : nil) {
            guard available, tab != 2 else { store.suspend(); return }
            store.select(tab == 0 ? .unfinished : .ended)
            await store.observe()
        }
        .navigationDestination(item: $sourceID) { destination($0) }
        .sheet(item: $selection, onDismiss: {
            defer { pendingSource = nil }
            if available, let pendingSource { sourceID = pendingSource }
        }) { task in
            AutomationPanel(tasks: [task], computer: computer, selectedID: task.id, store: store,
                            readOnly: !available || tab == 1, close: { selection = nil },
                            openSource: available ? { id in
                                pendingSource = id
                                selection = nil
                            } : nil)
                .padding(.horizontal, 5)
                .presentationDetents([.medium, .large])
                .presentationBackground(TalosPalette.panel)
        }
        .onChange(of: store.tasks) { _, tasks in
            if let selection, !tasks.contains(where: { $0.id == selection.id }) { self.selection = nil }
        }
        .onChange(of: available) { _, value in if !value { store.suspend() } }
        .onDisappear { store.suspend() }
    }
}

/// Only unfinished tasks belonging to a verified Session.
@MainActor
package struct SessionRoutines: View {
    @State private var store: AutomationStore
    @State private var selection: AutomationTask?
    private let computer: String
    private let ready: Bool

    package init(service: any AutomationServing, sessionID: String, computer: String, ready: Bool) {
        _store = State(initialValue: AutomationStore(service: service, sessionID: sessionID))
        self.computer = computer
        self.ready = ready
    }

    package var body: some View {
        TaskSections(store: store, ready: ready, selection: $selection) { _ in EmptyView() }
            .task(id: ready) {
                if ready { await store.observe() } else { store.suspend() }
            }
            .refreshable { if ready { await store.reload() } }
            .sheet(item: $selection) { task in
                AutomationPanel(tasks: [task], computer: computer, selectedID: task.id, store: store,
                                readOnly: !ready, close: { selection = nil })
                    .padding(.horizontal, 5)
                    .presentationDetents([.medium, .large])
                    .presentationBackground(TalosPalette.panel)
            }
            .onChange(of: store.tasks) {
                if let selection, !store.tasks.contains(where: { $0.id == selection.id }) { self.selection = nil }
            }
            .onDisappear { store.suspend() }
    }
}

@MainActor
private struct TaskSections<Source: View>: View {
    let store: AutomationStore
    let ready: Bool
    @Environment(\.dynamicTypeSize) private var typeSize
    @Binding var selection: AutomationTask?
    @ViewBuilder let source: (String) -> Source

    var body: some View {
        if !ready {
            Text("等待重新连接…").foregroundStyle(.secondary)
        } else if let failure = store.failure {
            Text(LocalizedStringKey(failure)).foregroundStyle(.secondary)
        } else if store.tasks.isEmpty {
            if store.loading { ProgressView() }
            else { Text("暂无任务").foregroundStyle(.secondary) }
        }
        if let notice = store.notice {
            Button { store.dismissNotice() } label: {
                HStack {
                    Text(LocalizedStringKey(notice)).foregroundStyle(.primary)
                    Spacer()
                    Image(systemName: "xmark").accessibilityLabel("关闭提示")
                }.frame(minHeight: 44)
            }
        }
        ForEach(store.tasks) { task in
            VStack(alignment: .leading, spacing: 0) {
                Button { selection = task } label: {
                    HStack(spacing: 12) {
                        ActivityGlyph(task.symbol, color: task.color, size: 42)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(verbatim: task.text).font(.callout.weight(.medium))
                                .lineLimit(typeSize.isAccessibilitySize ? nil : 2)
                            task.subtitle.font(.footnote).foregroundStyle(TalosPalette.muted)
                            if typeSize.isAccessibilitySize { task.stateLabel }
                        }.frame(maxWidth: .infinity, alignment: .leading)
                        if !typeSize.isAccessibilitySize { task.stateLabel.layoutPriority(1) }
                        Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(TalosPalette.muted)
                    }
                    .foregroundStyle(TalosPalette.ink).multilineTextAlignment(.leading)
                    .frame(minHeight: 77).contentShape(Rectangle())
                }.buttonStyle(.plain)
                let layout = typeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
                    : AnyLayout(HStackLayout(spacing: 18))
                layout {
                    source(task.sessionID)
                    if let action = task.action {
                        if store.pending == task.id {
                            ProgressView("正在提交…")
                        } else {
                            TaskControl(task: task, action: action, enabled: ready && store.canControl) {
                                store.submit(task)
                            }
                        }
                    }
                }
                .font(.footnote.weight(.medium)).tint(TalosPalette.blue)
                .padding(.leading, typeSize.isAccessibilitySize ? 0 : 54)
            }
        }
    }
}

private extension AutomationTask {
    var subtitle: Text {
        switch self {
        case .goal: return Text(verbatim: "Goal")
        case .loop(let loop):
            let schedule: Text = switch loop.schedule {
            case .fixedInterval(let minutes): Text("每 \(minutes) 分钟")
            case .modelDecided: Text("由模型安排")
            }
            let label = Text(verbatim: "Loop · ") + schedule
            if loop.status == .active, let due = loop.nextDueAt {
                return label + Text(verbatim: " · ") + Text(due, style: .date) + Text(verbatim: " ") + Text(due, style: .time)
            }
            return label
        }
    }

    var stateLabel: some View {
        let state: LocalizedStringKey
        let active: Bool
        switch self {
        case .goal(let goal):
            active = goal.status == .active
            state = switch goal.status {
            case .active: "进行中"
            case .paused: "已暂停"
            case .complete: "已完成"
            case .cleared: "已清除"
            }
        case .loop(let loop):
            active = loop.status == .active
            state = active ? "已安排" : "已停止"
        }
        return Text(state).font(.footnote).foregroundStyle(active ? TalosPalette.green : TalosPalette.muted)
    }
}

private struct TaskControl: View {
    let task: AutomationTask
    let action: AutomationAction
    let enabled: Bool
    let submit: () -> Void
    @State private var confirming = false

    @ViewBuilder var body: some View {
        Group {
            switch action {
            case .pauseGoal: Button("暂停 Goal", systemImage: "pause", action: submit)
            case .resumeGoal: Button("继续 Goal", systemImage: "play", action: submit)
            case .clearGoal, .stopLoop:
                let goal = if case .goal = task { true } else { false }
                let label: LocalizedStringKey = goal ? "取消目标" : "停止循环"
                let title: LocalizedStringKey = goal ? "取消目标？" : "停止循环？"
                Button(label, systemImage: goal ? "xmark.circle" : "stop", role: .destructive) { confirming = true }
                    .confirmationDialog(title, isPresented: $confirming, titleVisibility: .visible) {
                        Button(label, role: .destructive, action: submit)
                        Button("取消", role: .cancel) {}
                    } message: {
                        Text("“\(task.text)”将不再自动执行。当前轮次不会中断，已有对话会保留。")
                    }
                    .onChange(of: task) { _, _ in confirming = false }
                    .onChange(of: enabled) { _, _ in confirming = false }
            }
        }
        .frame(minHeight: 44)
        .disabled(!enabled)
    }
}

extension AutomationTask {
    var symbol: String {
        switch self {
        case .goal: SessionIcons.goal
        case .loop: SessionIcons.loop
        }
    }

    var title: LocalizedStringKey {
        switch self {
        case .goal(let goal):
            switch goal.status {
            case .active: "Goal · 进行中"
            case .paused: "Goal · 已暂停"
            case .complete: "Goal · 已完成"
            case .cleared: "Goal · 已清除"
            }
        case .loop(let loop): loop.status == .active ? "Loop · 已安排" : "Loop · 已停止"
        }
    }
}
#endif

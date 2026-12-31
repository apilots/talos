#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
public struct AutomationPanel: View {
    private let initialTasks: [AutomationTask]
    private var tasks: [AutomationTask] {
        guard let store else { return initialTasks }
        let ids = Set(initialTasks.map(\.id))
        return store.tasks.filter { ids.contains($0.id) }
    }
    private let computer: String
    private let store: AutomationStore?
    private let readOnly: Bool
    private let close: () -> Void
    private let openSource: ((String) -> Void)?
    @State private var selectedID: AutomationTask.ID?
    @State private var confirmation: AutomationTask?

    public init(tasks: [AutomationTask], computer: String, selectedID: AutomationTask.ID? = nil) {
        self.init(tasks: tasks, computer: computer, selectedID: selectedID, store: nil, readOnly: false, close: {})
    }

    init(tasks: [AutomationTask], computer: String, selectedID: AutomationTask.ID?,
                 store: AutomationStore?, readOnly: Bool, close: @escaping () -> Void,
                 openSource: ((String) -> Void)? = nil) {
        self.initialTasks = tasks
        self.computer = computer
        self.store = store
        self.readOnly = readOnly
        self.close = close
        self.openSource = openSource
        _selectedID = State(initialValue: selectedID ?? (tasks.count == 1 ? tasks.first?.id : nil))
    }

    private var selected: AutomationTask? { tasks.first { $0.id == selectedID } }
    private var confirming: Bool { confirmation != nil && confirmation == selected && !readOnly }
    private var title: Text {
        if confirming {
            if case .goal = selected { return Text("取消目标？") }
            return Text("停止循环？")
        }
        if let selected { return Text(verbatim: selected.text) }
        return tasks.isEmpty ? Text("自动化") : Text("循环任务")
    }

    private var back: (() -> Void)? {
        if confirming { return { confirmation = nil } }
        if selected != nil && tasks.count > 1 { return { selectedID = nil } }
        return nil
    }

    public var body: some View {
        ActivityPanel(title: title, back: back, close: close) {
            if let store, let failure = store.failure {
                Button { Task { await store.reload() } } label: {
                    Label(LocalizedStringKey(failure), systemImage: "arrow.clockwise")
                }.font(.footnote).frame(minHeight: 44)
            }
            if let store, let notice = store.notice {
                Button { store.dismissNotice() } label: {
                    Label(LocalizedStringKey(notice), systemImage: "xmark.circle")
                }.font(.footnote).frame(minHeight: 44)
            }
            if let selected {
                if confirming {
                    Group {
                        if case .goal = selected {
                            Text("取消后无法继续此目标。当前轮次不会中断，已有对话会保留。")
                        } else {
                            Text("停止后不再安排下一轮，当前执行不受影响。")
                        }
                    }
                    .font(.subheadline).lineSpacing(5).foregroundStyle(TalosPalette.dim)
                    .padding(.vertical, 12)
                    Text(verbatim: selected.text).font(.footnote).padding(.bottom, 12)
                } else {
                    TaskSummary(task: selected, computer: computer)
                    if let openSource {
                        Button { openSource(selected.sessionID) } label: {
                            Label("打开来源会话", systemImage: "message")
                                .font(.subheadline.weight(.semibold))
                                .frame(maxWidth: .infinity, minHeight: 46)
                                .background(TalosPalette.light, in: Capsule())
                        }
                        .disabled(store?.pending != nil)
                        .padding(.bottom, 8)
                    }
                }
                if !readOnly, let action = selected.action {
                    if store?.pending == selected.id {
                        ProgressView("正在提交…").frame(minHeight: 46)
                    } else {
                        VStack(spacing: 8) {
                            if !confirming, action != selected.cancellation {
                                control(action, task: selected)
                            }
                            if let cancellation = selected.cancellation {
                                control(cancellation, task: selected)
                            }
                        }
                        .disabled(store?.canControl == false)
                        .opacity(store?.canControl == false ? 0.5 : 1)
                    }
                }
            } else {
                ForEach(tasks) { task in
                    Button { selectedID = task.id } label: {
                        HStack(spacing: 10) {
                            ActivityGlyph(task.symbol, color: task.color)
                            Text(verbatim: task.text).font(.subheadline.weight(.medium))
                                .frame(maxWidth: .infinity, alignment: .leading)
                            Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(TalosPalette.muted)
                        }.frame(minHeight: 60).contentShape(Rectangle())
                    }
                }
            }
        }
        .privacySensitive()
        .onChange(of: selected) { _, _ in confirmation = nil }
        .onChange(of: readOnly) { _, _ in confirmation = nil }
        .onChange(of: store?.canControl) { _, allowed in if allowed == false { confirmation = nil } }
    }

    private func control(_ action: AutomationAction, task: AutomationTask) -> some View {
        Button {
            if action == task.cancellation {
                if confirming {
                    confirmation = nil
                    store?.cancel(task)
                } else {
                    confirmation = task
                }
            } else {
                confirmation = nil
                store?.submit(task)
            }
        } label: {
            Group {
                switch action {
                case .pauseGoal: Label("暂停", systemImage: "pause")
                case .resumeGoal: Label("继续", systemImage: "play")
                case .clearGoal: Label("取消目标", systemImage: "xmark.circle")
                case .stopLoop:
                    if confirming { Text("停止循环") } else { Label("停止循环", systemImage: "stop") }
                }
            }
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(confirming ? TalosPalette.base : TalosPalette.dim)
            .frame(maxWidth: .infinity, minHeight: 46)
            .background(confirming ? TalosPalette.ink : TalosPalette.light, in: Capsule())
        }
    }
}

struct TaskSummary: View {
    let task: AutomationTask
    let computer: String
    @Environment(\.locale) private var locale

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                ActivityGlyph(task.symbol, color: task.color, size: 42)
                VStack(alignment: .leading, spacing: 3) {
                    Text(task.title).font(.callout.weight(.semibold))
                    if !computer.isEmpty {
                        Text(verbatim: computer).font(.footnote).foregroundStyle(TalosPalette.muted)
                    }
                }
            }
            Text(verbatim: task.text).font(.subheadline).lineSpacing(5)
                .foregroundStyle(TalosPalette.dim).textSelection(.enabled)
            if case .loop(let loop) = task {
                HStack(spacing: 7) {
                    Image(systemName: "clock").accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 3) {
                        switch loop.schedule {
                        case .fixedInterval(let minutes): Text("每 \(minutes) 分钟")
                        case .modelDecided: Text("由模型安排")
                        }
                        if loop.status == .active, let due = loop.nextDueAt {
                            Text("下次执行 \(due.formatted(.dateTime.month().day().hour().minute().locale(locale)))")
                        }
                    }
                }.font(.subheadline).foregroundStyle(TalosPalette.dim)
            }
        }
        .padding(.top, 4).padding(.bottom, 14)
    }
}

extension AutomationTask {
    var color: Color {
        switch self {
        case .goal: TalosPalette.gold
        case .loop: Color(uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(red: 0.72, green: 0.63, blue: 0.99, alpha: 1)
                : UIColor(red: 0.46, green: 0.33, blue: 0.72, alpha: 1)
        })
        }
    }
}
#endif

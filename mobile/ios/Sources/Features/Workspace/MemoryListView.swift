#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
public struct MemoryListView: View {
    private let service: any WorkspaceServing
    private let computer: String
    @State private var results = WorkspaceLoad<MemoryResults>()
    @State private var query = ""
    @State private var kind: WorkspaceMemory.Kind?
    @State private var date: Date?
    @State private var selected: WorkspaceMemory?
    @State private var revision = 0
    @Environment(\.calendar) private var calendar

    public init(service: any WorkspaceServing, computer: String = "") {
        self.service = service
        self.computer = computer
    }

    private var filter: MemoryFilter { MemoryFilter(query: query, kind: kind, date: date, calendar: calendar) }

    public var body: some View {
        let current = results.value?.filter == filter ? results.value : nil
        let groups = Dictionary(grouping: current?.entries ?? [], by: \.sourceDate)
        WorkspaceCollection(title: "记忆", prompt: "搜索记忆", computer: computer, query: $query) {
            if kind != nil || date != nil {
                HStack {
                    if let kind {
                        Button { self.kind = nil } label: { Label(kind.title, systemImage: "xmark") }
                    }
                    if let date {
                        DatePicker("日期", selection: Binding(get: { date }, set: { self.date = $0 }),
                                   displayedComponents: .date).labelsHidden()
                        Button { self.date = nil } label: {
                            Image(systemName: "xmark").frame(width: 44, height: 44)
                        }.accessibilityLabel("清除日期")
                    }
                    Spacer()
                }.font(.subheadline).frame(minHeight: 44)
            }
        } rows: {
            WorkspaceStatus(load: results, empty: groups.isEmpty, filtered: filter != MemoryFilter()) { revision += 1 }
            ForEach(groups.keys.sorted(by: >), id: \.self) { day in
                Text(verbatim: day).font(.footnote.weight(.medium)).foregroundStyle(TalosPalette.muted)
                    .padding(.top, 14).padding(.bottom, 5)
                ForEach(groups[day] ?? []) { entry in
                    Button { selected = entry } label: {
                        WorkspaceRow(symbol: entry.kind.symbol, color: entry.kind.color, name: entry.title) {
                            entry.metadata
                        } status: { EmptyView() }
                    }.buttonStyle(.plain)
                }
            }
            if let current, current.nextCursor != nil && results.failure == nil {
                Button("加载更多") { Task { await fetch(current.filter, previous: current) } }
                    .frame(maxWidth: .infinity, minHeight: 44).disabled(results.loading)
            }
        }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Picker("记忆类型", selection: $kind) {
                        Text("全部").tag(Optional<WorkspaceMemory.Kind>.none)
                        ForEach(WorkspaceMemory.Kind.allCases, id: \.self) { kind in
                            Label(kind.title, systemImage: kind.symbol).tag(Optional(kind))
                        }
                    }
                    Button("选择日期", systemImage: "calendar") { date = date ?? .now }
                    Button("清除筛选") { kind = nil; date = nil }
                } label: { Image(systemName: "line.3.horizontal.decrease") }
                    .accessibilityLabel("筛选记忆")
            }
        }
        .task(id: LoadKey(filter: filter, revision: revision)) { await fetch(filter) }
        .refreshable { await fetch(filter) }
        .sheet(item: $selected) { MemoryDetail(service: service, entry: $0, computer: computer) }
    }

    private struct LoadKey: Equatable {
        let filter: MemoryFilter
        let revision: Int
    }

    private func fetch(_ requested: MemoryFilter, previous: MemoryResults? = nil) async {
        guard requested == filter else { return }
        await results.load(keepingValue: previous != nil) {
            if previous == nil && !requested.query.isEmpty { try await Task.sleep(for: .milliseconds(280)) }
            var entries = previous ?? MemoryResults(filter: requested)
            let page = try await service.memories(requested, cursor: entries.nextCursor)
            try entries.append(page)
            return entries
        }
    }
}

struct MemoryDetail: View {
    let service: any WorkspaceServing
    let entry: WorkspaceMemory
    var computer: String = ""
    @State private var detail = WorkspaceLoad<WorkspaceMemory>()
    @State private var showDay = false
    @State private var revision = 0

    var body: some View {
        WorkspaceSheet(title: entry.title) {
            WorkspaceStatus(load: detail) { revision += 1 }
            if let memory = detail.value {
                (memory.metadata + Text(verbatim: " · " + memory.sourceDate))
                    .font(.subheadline).foregroundStyle(TalosPalette.muted)
                Text(verbatim: memory.text).font(.callout).lineSpacing(6).textSelection(.enabled)
                if let reader = service as? any DayMemoryReading {
                    Button { showDay = true } label: {
                        HStack(spacing: 12) {
                            Image(systemName: "calendar")
                            VStack(alignment: .leading, spacing: 3) {
                                Text("查看当日记忆").font(.callout.weight(.medium))
                                if !computer.isEmpty {
                                    Text(verbatim: computer).font(.footnote).foregroundStyle(TalosPalette.muted)
                                }
                            }
                            Spacer()
                            Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(TalosPalette.muted)
                        }.multilineTextAlignment(.leading).frame(minHeight: 54).contentShape(Rectangle())
                    }
                    .sheet(isPresented: $showDay) { DayMemoryView(reader: reader, entry: memory) }
                }
            }
        }
        .task(id: revision) { await detail.load { try await service.memory(entry) } }
    }
}

struct DayMemoryView: View {
    let reader: any DayMemoryReading
    let entry: WorkspaceMemory
    @State private var load = WorkspaceLoad<String>()
    @State private var revision = 0

    var body: some View {
        WorkspaceSheet(title: entry.sourceDate) {
            WorkspaceStatus(load: load, empty: load.value?.isEmpty == true) { revision += 1 }
            if let text = load.value {
                ForEach(Array(DayMemoryText.lines(text).enumerated()), id: \.offset) { _, line in
                    let heading = line.hasPrefix("### ")
                    Text(verbatim: heading ? String(line.dropFirst(4)) : line)
                        .font(heading ? .headline : .callout)
                        .foregroundStyle(heading ? TalosPalette.ink : TalosPalette.dim)
                        .lineSpacing(6).textSelection(.enabled)
                }
            }
        }
        .task(id: revision) {
            await load.load { try await reader.dayMemory(for: entry) }
        }
    }
}

private extension WorkspaceMemory {
    var metadata: Text {
        let priority: Text = switch importance {
        case .low: Text("重要性低")
        case .normal: Text("重要性中")
        case .high: Text("重要性高")
        }
        return Text(kind.title) + Text(verbatim: " · ") + priority
    }
}

private extension WorkspaceMemory.Kind {
    var title: LocalizedStringKey {
        switch self {
        case .preference: "偏好"
        case .decision: "决定"
        case .fact: "事实"
        case .task: "任务"
        case .episode: "事件"
        }
    }

    var symbol: String {
        switch self {
        case .preference: "bookmark"
        case .decision: "lightbulb"
        case .fact: "book"
        case .task: "checklist"
        case .episode: "calendar"
        }
    }

    var color: Color {
        switch self {
        case .preference: Color(uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(red: 0.72, green: 0.63, blue: 0.99, alpha: 1)
                : UIColor(red: 0.46, green: 0.33, blue: 0.72, alpha: 1)
        })
        case .decision, .episode: TalosPalette.gold
        case .fact, .task: TalosPalette.green
        }
    }
}
#endif

#if os(iOS)
import TalosModels
import TalosUI
import SwiftUI

@MainActor
public struct SubagentPanel: View {
    private let initialChildren: [SessionChild]
    private var children: [SessionChild] { store?.children ?? initialChildren }
    private let store: SubagentStore?
    private let select: (SessionChild) -> Void
    private let close: () -> Void

    public init(children: [SessionChild]) {
        initialChildren = children
        store = nil
        close = {}
        select = { _ in }
    }

    init(store: SubagentStore, select: @escaping (SessionChild) -> Void, close: @escaping () -> Void) {
        initialChildren = []
        self.store = store
        self.select = select
        self.close = close
    }

    public var body: some View {
        ActivityPanel(title: Text("子代理"), close: close) {
            if let store, store.failed {
                Button { Task { await store.reload() } } label: {
                    Label("状态刷新失败，点击重试。", systemImage: "arrow.clockwise")
                }.font(.footnote).frame(minHeight: 44)
            }
            if let store, children.isEmpty && !store.failed {
                if store.loaded { Text("暂无子代理").foregroundStyle(TalosPalette.muted).padding(.vertical) }
                else { ProgressView().frame(maxWidth: .infinity) }
            }
            ForEach(SubagentGroup.ordered(children)) { group in
                Text(group.id.label).font(.footnote.weight(.medium))
                    .foregroundStyle(TalosPalette.muted)
                    .padding(.top, 7).padding(.bottom, 2)
                    .accessibilityAddTraits(.isHeader)
                ForEach(group.children) { child in row(child) }
            }
        }
        .privacySensitive()
    }

    private func row(_ child: SessionChild) -> some View {
        Button {
            select(child)
        } label: {
            HStack(spacing: 10) {
                let icons = ["hexagon.fill", "circle.hexagongrid.fill", "diamond.fill", "seal.fill"]
                let colors = [TalosPalette.green, .purple, TalosPalette.blue, TalosPalette.gold]
                let index = child.id.utf8.reduce(0) { ($0 + Int($1)) % icons.count }
                Image(systemName: icons[index]).font(.body).foregroundStyle(colors[index])
                    .frame(minWidth: 34, minHeight: 34)
                    .background(colors[index].opacity(0.11), in: RoundedRectangle(cornerRadius: 12))
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: child.name).font(.subheadline.weight(.medium))
                    Text(child.status.label).font(.caption).foregroundStyle(TalosPalette.muted)
                }
                    .frame(maxWidth: .infinity, alignment: .leading)
                elapsed(child).font(.caption.monospacedDigit()).foregroundStyle(TalosPalette.muted)
                if child.status == .running { ProgressView().controlSize(.mini).tint(TalosPalette.blue) }
                Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(TalosPalette.muted)
            }
            .frame(minHeight: 60).contentShape(Rectangle())
        }
        .accessibilityValue(Text(child.status.label))
    }

    private func elapsed(_ child: SessionChild) -> Text {
        if child.status.active { return Text(child.statusAt, style: .relative) }
        return Text(child.statusAt, format: .relative(presentation: .named))
    }
}

package extension SessionChild {
    var name: String {
        let path = path.hasPrefix("/root/") ? String(path.dropFirst(6)) : path
        return path.replacingOccurrences(of: "/", with: " / ").replacingOccurrences(of: "_", with: " ")
    }
}

private extension SessionChild.Status {
    var label: LocalizedStringKey {
        switch self {
        case .running: "运行中"
        case .waitingUserAction: "等待确认"
        case .cancelling: "正在停止"
        case .completed: "已完成"
        case .failed: "失败"
        case .interrupted: "已中断"
        }
    }
}
#endif

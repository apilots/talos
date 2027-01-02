#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

private extension ComposerCommand {
    var details: (String, LocalizedStringKey) {
        switch self {
        case .compact: ("arrow.down.right.and.arrow.up.left", "压缩上下文")
        case .clear: ("eraser", "清空上下文")
        case .status: ("info.circle", "查看会话状态")
        case .side: ("bubble.left.and.bubble.right", "开始侧聊")
        case .model: ("cube", "切换模型")
        case .goal: (SessionIcons.goal, "持续推进目标")
        case .loop: (SessionIcons.loop, "循环执行")
        }
    }
}

private extension ComposerSuggestion {
    var identifier: String {
        switch self {
        case .command(let command): "session.command." + command.rawValue
        case .skill(let skill): "session.skill." + skill.name
        }
    }
}

struct ComposerSuggestionList: View {
    let items: [ComposerSuggestion]
    let highlighted: Int?
    let loading: Bool
    let error: String?
    let close: () -> Void
    let select: (ComposerSuggestion) -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(items.indices, id: \.self) { index in
                            let item = items[index]
                            Button { select(item) } label: {
                                row(item)
                                    .padding(.horizontal, 8)
                                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                                    .contentShape(Rectangle())
                            }
                            .accessibilityIdentifier(item.identifier)
                            .buttonStyle(.plain)
                            .background(index == (highlighted ?? 0) ? TalosPalette.light : .clear,
                                        in: RoundedRectangle(cornerRadius: 12))
                            .id(index)
                        }
                        if loading {
                            ProgressView("正在加载技能…").progressViewStyle(.circular)
                        } else if let error {
                            Text(LocalizedStringKey(error)).foregroundStyle(TalosPalette.gold)
                        } else if items.isEmpty {
                            Text("没有匹配的建议")
                        }
                    }
                    .font(.footnote).foregroundStyle(TalosPalette.muted)
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                }
                .scrollBounceBehavior(.basedOnSize)
                .onChange(of: highlighted) { _, index in proxy.scrollTo(index ?? 0) }
            }
            Button(action: close) {
                Image(systemName: "xmark").font(.footnote).frame(width: 44, height: 44)
            }
            .buttonStyle(.plain).foregroundStyle(TalosPalette.muted)
            .accessibilityLabel("收起建议")
        }
        .frame(height: min(180, CGFloat(items.count + (loading || error != nil || items.isEmpty ? 1 : 0)) * 50))
    }

    @ViewBuilder
    private func row(_ item: ComposerSuggestion) -> some View {
        switch item {
        case .command(let command):
            HStack {
                Image(systemName: command.details.0).frame(width: 21)
                Text(verbatim: "/" + command.rawValue)
                    .font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.ink)
                Spacer(minLength: 4)
                Text(command.details.1).lineLimit(1)
            }
        case .skill(let skill): SkillRow(skill: skill)
        }
    }
}

private struct SkillRow: View {
    let skill: ComposerSkill

    var body: some View {
        HStack {
            Image(systemName: skill.scope == "plugin" ? "puzzlepiece.extension" : "bolt")
                .frame(width: 21)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: skill.title).font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.ink)
                Text(verbatim: skill.summary).font(.caption)
            }
            Spacer(minLength: 4)
            Text(verbatim: skill.scope.capitalized).font(.caption)
        }
        .lineLimit(1).foregroundStyle(TalosPalette.muted)
        .frame(minHeight: 48)
    }
}

@MainActor
struct PluginSkillPicker: View {
    let scope: SessionScope
    let choose: (ComposerSkill) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var skills: [ComposerSkill]?
    @State private var error: String?

    private var filtered: [ComposerSkill] {
        (skills ?? []).filter {
            query.isEmpty || $0.title.localizedCaseInsensitiveContains(query) ||
                $0.name.localizedCaseInsensitiveContains(query) || $0.summary.localizedCaseInsensitiveContains(query)
        }
    }

    var body: some View {
        NavigationStack {
            List {
                if let error {
                    Text(LocalizedStringKey(error))
                } else if skills == nil {
                    ProgressView("正在加载技能…")
                } else if filtered.isEmpty {
                    Text(query.isEmpty ? "没有可用的插件技能" : "没有匹配的建议")
                } else {
                    ForEach(Array(filtered.enumerated()), id: \.offset) { _, skill in
                        Button { choose(skill) } label: { SkillRow(skill: skill) }
                            .accessibilityIdentifier("session.skill." + skill.name)
                    }
                }
            }
            .navigationTitle("插件技能")
            .navigationBarTitleDisplayMode(.inline)
            .searchable(text: $query, prompt: "搜索插件技能")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("取消") { dismiss() } }
            }
            .task {
                do {
                    let service = scope.service as? any ComposerSkillServing
                    let values = try await service?.pluginSkills() ?? []
                    try Task.checkCancellation()
                    skills = values
                } catch {
                    guard !Task.isCancelled else { return }
                    self.error = scope.explain(error, fallback: "无法加载技能")
                }
            }
        }
        .presentationDetents([.medium, .large])
    }
}
#endif

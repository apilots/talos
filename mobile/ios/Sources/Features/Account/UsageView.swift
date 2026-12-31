#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

private struct UsageBar: View {
    let item: UsageBucket
    let maximum: UInt64
    let height: CGFloat
    let selected: Bool

    var body: some View {
        Group {
            if let count = item.tokens {
                UnevenRoundedRectangle(topLeadingRadius: 6, bottomLeadingRadius: 2,
                                       bottomTrailingRadius: 2, topTrailingRadius: 6)
                    .fill(selected ? TalosPalette.mint : TalosPalette.chartMuted)
                    .frame(height: max(2, height * CGFloat(count) / CGFloat(max(1, maximum))))
                    .overlay(alignment: .top) {
                        if item.partial { Text(verbatim: "*").font(.caption).offset(y: -14) }
                    }
            } else {
                Text(verbatim: "–").font(.caption).foregroundStyle(TalosPalette.muted)
            }
        }
        .frame(maxWidth: .infinity, minHeight: height, alignment: .bottom)
    }
}

struct UsageSummary: View {
    let store: SettingsStore
    @Environment(\.dynamicTypeSize) private var type

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("近 7 天用量 · \(store.computer.name)").lineLimit(2).truncationMode(.middle)
                Spacer(minLength: 0)
                Image(systemName: "chevron.forward").font(.caption).accessibilityHidden(true)
            }
            .font(.footnote).foregroundStyle(TalosPalette.muted)
            switch store.usage {
            case .loading: ProgressView()
            case .failed: Text("无法读取用量")
            case .denied: Text("无权限")
            case .loaded(let profile):
                let days = UsageBucket.series(profile, weekly: false)
                let total = UsageBucket(profile.days.suffix(7))
                let maximum = days.compactMap(\.tokens).max() ?? 0
                if let count = total.tokens {
                    let layout = type.isAccessibilitySize
                        ? AnyLayout(VStackLayout(alignment: .leading, spacing: 10))
                        : AnyLayout(HStackLayout(spacing: 8))
                    layout {
                        VStack(alignment: .leading, spacing: 3) {
                            (Text(count.formatted()).font(.title.weight(.semibold)).tracking(-0.8)
                             + Text(verbatim: " Tokens").font(.footnote).foregroundColor(TalosPalette.muted))
                                .lineLimit(type.isAccessibilitySize ? nil : 1).minimumScaleFactor(0.65)
                            if total.partial {
                                Text("仅统计有数据的日期").font(.caption).foregroundStyle(TalosPalette.muted)
                            }
                        }
                        if !type.isAccessibilitySize { Spacer(minLength: 0) }
                        HStack(alignment: .bottom, spacing: 5) {
                            ForEach(days) { item in
                                UsageBar(item: item, maximum: maximum, height: 48, selected: days.last?.id == item.id)
                            }
                        }
                        .frame(width: 102)
                        .accessibilityHidden(true)
                    }
                } else {
                    Text("暂无用量数据").foregroundStyle(TalosPalette.muted)
                }
            }
        }
        .frame(minHeight: 78, alignment: .leading)
        .padding(.horizontal, 19).padding(.top, 18).padding(.bottom, 21)
        .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 22))
        .accessibilityElement(children: .combine)
    }
}

struct UsageView: View {
    let account: AccountCoordinator
    let store: SettingsStore
    @State var weekly = false
    @State private var selected: String?
    @Environment(\.locale) private var locale
    @Environment(\.dynamicTypeSize) private var type

    var body: some View {
        AccountPage(title: talosLocalized("用量详情", locale: locale)) {
            let layout = type.isAccessibilitySize
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4))
                : AnyLayout(HStackLayout(spacing: 10))
            layout {
                ComputerMenu(account: account, store: store)
                if !type.isAccessibilitySize { Spacer(minLength: 0) }
                HStack(spacing: 0) {
                    period("按天", isWeek: false)
                    period("按周", isWeek: true)
                }
                .padding(3).background(TalosPalette.panel, in: Capsule())
                .layoutPriority(1)
            }
            .padding(.top, 12).padding(.bottom, 26)
            switch store.usage {
            case .loading: ProgressView().frame(maxWidth: .infinity)
            case .failed: Text("无法读取用量")
            case .denied: Text("没有权限读取用量。")
            case .loaded(let profile):
                chart(profile)
                if !profile.models.isEmpty || profile.cacheReads != nil {
                    ModelBreakdown(profile: profile)
                }
            }
        }
        .onChange(of: weekly) { selected = nil }
        .task(id: account.sessionReady ? store.revision : nil) {
            guard account.sessionReady else { return }
            selected = nil
            account.refreshHosts()
            await store.loadUsage()
        }
        .refreshable { store.select(store.computer) }
    }

    private func period(_ title: LocalizedStringKey, isWeek: Bool) -> some View {
        Button { weekly = isWeek } label: {
            Text(title).font(.subheadline.weight(.medium))
                .foregroundStyle(weekly == isWeek ? TalosPalette.ink : TalosPalette.muted)
                .padding(.horizontal, 10).frame(minWidth: 58, minHeight: 44)
                .background(weekly == isWeek ? TalosPalette.raised : .clear, in: Capsule())
        }
        .accessibilityIdentifier(isWeek ? "usage.weekly" : "usage.daily")
        .accessibilityAddTraits(weekly == isWeek ? .isSelected : [])
    }

    private func chart(_ profile: ProfileUsage) -> some View {
        let series = UsageBucket.series(profile, weekly: weekly)
        let total = UsageBucket(profile.days.suffix(weekly ? 28 : 7))
        let current = series.first { $0.id == selected } ?? total
        let maximum = series.compactMap(\.tokens).max() ?? 0
        return VStack(alignment: .leading, spacing: 0) {
            if selected != nil {
                Text(verbatim: (current.id == current.end ? current.id : current.id + " – " + current.end) + " · Tokens")
                    .font(.subheadline).foregroundStyle(TalosPalette.muted)
            } else {
                Text(weekly ? "近 4 周 · Tokens" : "近 7 天 · Tokens")
                    .font(.subheadline).foregroundStyle(TalosPalette.muted)
            }
            if total.tokens == nil {
                VStack(spacing: 10) {
                    Image(systemName: "chart.bar").font(.title2).accessibilityHidden(true)
                    Text("暂无用量数据").font(.subheadline)
                }
                .foregroundStyle(TalosPalette.muted)
                .frame(maxWidth: .infinity, minHeight: 120)
            } else {
                if let count = current.tokens {
                    Text(count.formatted()).font(.largeTitle.weight(.semibold)).tracking(-1)
                        .lineLimit(1).minimumScaleFactor(0.55).padding(.top, 4)
                } else {
                    Text("暂无用量数据").foregroundStyle(TalosPalette.muted).padding(.top, 8)
                }
                HStack(alignment: .bottom, spacing: 0) {
                    ForEach(series) { item in
                        Button { selected = selected == item.id ? nil : item.id } label: {
                            VStack(spacing: 10) {
                                UsageBar(item: item, maximum: maximum, height: 128,
                                         selected: selected == nil || selected == item.id)
                                    .frame(width: weekly ? 38 : 26)
                                Text(verbatim: weekly ? item.id.dropFirst(5).replacingOccurrences(of: "-", with: "/")
                                     : item.dayLabel(locale: locale))
                                    .font(.caption).lineLimit(1).minimumScaleFactor(0.72)
                                    .foregroundStyle(selected == item.id ? TalosPalette.ink : TalosPalette.muted)
                            }
                            .frame(maxWidth: .infinity)
                            .contentShape(Rectangle())
                        }
                        .accessibilityLabel(Text(verbatim: item.id))
                        .accessibilityValue(item.tokens.map { Text("\($0) Tokens") } ?? Text("暂无用量数据"))
                        .accessibilityAddTraits(selected == item.id ? .isSelected : [])
                    }
                }
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                .padding(.top, 32).padding(.bottom, 10)
                if total.partial {
                    Text("– 表示无数据，* 表示部分日期有数据。")
                        .font(.caption).foregroundStyle(TalosPalette.muted).padding(.top, 10)
                }
            }
        }
        .padding(19)
        .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 22))
    }
}

private struct ModelBreakdown: View {
    let profile: ProfileUsage
    @Environment(\.dynamicTypeSize) private var type

    private func color(_ index: Int) -> Color {
        let colors: [Color] = [TalosPalette.mint, TalosPalette.blue, TalosPalette.gold, .purple, .pink, .indigo]
        return colors[index % colors.count]
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("模型用量 · 累计").font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
                .accessibilityAddTraits(.isHeader)
            if let shares = ModelShares(profile.models) {
                GeometryReader { proxy in
                    HStack(spacing: 0) {
                        ForEach(shares.fractions.indices, id: \.self) { index in
                            color(index).frame(width: proxy.size.width * shares.fractions[index])
                                .overlay(alignment: .leading) {
                                    if index > 0 { TalosPalette.base.frame(width: 2) }
                                }
                        }
                    }
                }
                .frame(height: 9).clipShape(Capsule())
                .padding(.top, 17).padding(.bottom, 15).accessibilityHidden(true)
            }

            ForEach(profile.models.indices, id: \.self) { index in
                let model = profile.models[index]
                HStack(spacing: 9) {
                    Circle().fill(color(index)).frame(width: 9, height: 9).accessibilityHidden(true)
                    let layout = type.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout())
                    layout {
                        VStack(alignment: .leading) {
                            Text(verbatim: model.name)
                            if profile.models.contains(where: { $0.name == model.name && $0.provider != model.provider }) {
                                Text(verbatim: model.provider).font(.caption).foregroundStyle(TalosPalette.muted)
                            }
                        }
                        if !type.isAccessibilitySize { Spacer(minLength: 0) }
                        Text(model.tokens?.formatted() ?? "–").monospacedDigit().layoutPriority(1)
                    }
                }
                .font(.subheadline.weight(.medium)).frame(minHeight: 42)
                .accessibilityElement(children: .combine)
            }
            AccountDivider().padding(.vertical, 17)
            HStack {
                Text("缓存读取")
                Spacer()
                Text(verbatim: profile.cacheReads.map { $0.formatted() + " Tokens" } ?? "–")
            }
            .font(.subheadline).foregroundStyle(TalosPalette.muted)
        }
        .padding(.top, 24)
    }
}
#endif

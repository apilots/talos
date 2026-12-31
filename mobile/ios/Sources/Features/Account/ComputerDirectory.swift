#if os(iOS)
import TalosUI
import TalosModels
import SwiftUI

@MainActor
struct ComputerDirectory: View {
    let account: AccountCoordinator
    let serviceName: String
    let onLogout: () -> Void
    @State private var help: Help?
    @ScaledMetric(relativeTo: .title) private var titleSize: CGFloat = 29
    @ScaledMetric(relativeTo: .callout) private var nameSize: CGFloat = 16.5
    @ScaledMetric(relativeTo: .footnote) private var statusSize: CGFloat = 13.5

    init(account: AccountCoordinator, serviceName: String, help: Help? = nil, onLogout: @escaping () -> Void) {
        self.account = account
        self.serviceName = serviceName
        self.onLogout = onLogout
        _help = State(initialValue: help)
    }

    enum Help {
        case add, offline(Computer)
    }

    var body: some View {
        StartupScreen {
            if account.directoryError || account.computers.isEmpty || help != nil {
                guide
            } else {
                picker
            }
        }
        .onChange(of: account.directoryError) { _, failed in
            if failed { help = nil }
        }
    }

    private var picker: some View {
        Group {
            header
            VStack(alignment: .leading, spacing: 3) {
                Text("选择电脑").font(.system(size: titleSize, weight: .semibold)).tracking(-0.6)
                    .frame(minHeight: 42).accessibilityAddTraits(.isHeader)
                Text("会话和任务将在所选电脑上运行。")
                    .foregroundStyle(TalosPalette.muted).frame(minHeight: 25)
            }
            .multilineTextAlignment(.leading)
            .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 36)
            VStack(spacing: 0) {
                ForEach(account.computers) { computer in
                    device(computer)
                        .overlay(alignment: .bottom) {
                            if computer.id != account.computers.last?.id {
                                TalosPalette.line.frame(height: 1)
                            }
                        }
                }
            }
            .padding(.horizontal, 16)
            .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 22))
            .padding(.top, 28)
            Button { help = .add } label: {
                HStack(spacing: 7) {
                    Image(systemName: "plus").font(.body)
                    Text("添加电脑")
                }
                .frame(maxWidth: .infinity, minHeight: 48)
            }
            .padding(.top, 10)
            Spacer(minLength: 44)
            Button { account.refresh() } label: {
                HStack(spacing: 7) {
                    service
                    if account.isRefreshing {
                        ProgressView().controlSize(.small)
                    } else {
                        Image(systemName: "arrow.clockwise")
                    }
                }
                .font(.footnote).foregroundStyle(TalosPalette.muted)
                .frame(minHeight: 44).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(account.isRefreshing)
            .accessibilityLabel(account.isRefreshing ? Text("刷新中") : Text("刷新电脑列表"))
            .accessibilityValue(serviceName)
            .accessibilityIdentifier("computers.refresh")
        }
    }

    private var header: some View {
        let name = account.credential?.account.username ?? ""
        return HStack(spacing: 10) {
            AccountAvatar(name: name, size: 34)
            Text(name).font(.callout.weight(.medium)).lineLimit(1)
            Spacer(minLength: 0)
            Button("切换账号", action: onLogout).layoutPriority(1)
        }
        .frame(minHeight: 52).padding(.horizontal, -7)
    }

    private var service: some View {
        HStack(spacing: 7) {
            if !account.directoryError {
                Circle().fill(TalosPalette.green).frame(width: 7, height: 7)
            }
            Text(serviceName).accessibilityLabel("连接服务").accessibilityValue(Text(verbatim: serviceName))
        }
        .font(.footnote).foregroundStyle(TalosPalette.muted).frame(minHeight: 19)
    }

    @ViewBuilder private var guide: some View {
        Spacer(minLength: 30)
        if account.directoryError {
            StartupHero(symbol: "icloud.slash", title: "无法刷新电脑列表", detail: "请检查网络连接后重试。")
        } else if case .offline(let computer) = help {
            StartupHero(symbol: "desktopcomputer", title: "\(computer.name) 已离线",
                        detail: "服务连接正常，请检查这台电脑。")
            steps(["唤醒电脑，确认它已联网。", "打开 Talos Desktop，确认已登录同一账号。"])
        } else {
            StartupHero(symbol: "laptopcomputer", badge: "plus",
                        title: help == nil ? "还没有连接电脑" : "添加电脑",
                        detail: "在电脑上完成以下两步，本机就能找到它。")
            steps(["在电脑上打开 Talos Desktop。", "使用相同的 Talos Cloud 账号登录，电脑会自动注册。"])
        }
        Spacer(minLength: 44)
        if account.isRefreshing {
            ProgressView().frame(minHeight: 53).accessibilityLabel("刷新中")
        } else {
            Button(refreshTitle) {
                help = nil
                account.refresh()
            }
            .buttonStyle(PrimaryAction())
            .accessibilityIdentifier("computers.refresh")
        }
        if help != nil {
            Button("选择其他电脑") { help = nil }.padding(.top, 5)
        } else {
            Button("换个账号登录", action: onLogout).padding(.top, 5)
        }
        service.padding(.top, 21)
    }

    private var refreshTitle: LocalizedStringKey {
        if case .offline = help { return "重新检查状态" }
        return "刷新电脑列表"
    }

    private func steps(_ items: [LocalizedStringKey]) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            ForEach(items.indices, id: \.self) { index in
                HStack(alignment: .top, spacing: 12) {
                    Text(String(index + 1)).font(.footnote.weight(.medium))
                        .frame(minWidth: 24, minHeight: 24)
                        .background(TalosPalette.light, in: Circle())
                    Text(items[index]).lineSpacing(5).frame(minHeight: 24)
                }
                .accessibilityElement(children: .combine)
            }
        }
        .multilineTextAlignment(.leading).foregroundStyle(TalosPalette.dim)
        .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 37).padding(.bottom, 9)
    }

    private func device(_ computer: Computer) -> some View {
        let laptop = ["laptop", "macbook", "笔记本"].contains { computer.name.localizedCaseInsensitiveContains($0) }
        return Button {
            if computer.available { account.select(computer) }
            else { help = .offline(computer) }
        } label: {
            HStack(spacing: 13) {
                Image(systemName: laptop ? "laptopcomputer" : "desktopcomputer")
                    .symbolRenderingMode(.monochrome)
                    .font(.system(size: 18)).foregroundStyle(TalosPalette.dim)
                    .frame(width: 42, height: 42)
                    .background(TalosPalette.light, in: RoundedRectangle(cornerRadius: 14))
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    Text(computer.name).font(.system(size: nameSize, weight: .medium)).tracking(-0.2)
                        .frame(minHeight: 24)
                    HStack(spacing: 6) {
                        if computer.available {
                            Circle().fill(TalosPalette.green).frame(width: 7, height: 7)
                        }
                        (computer.available ? Text("在线") : Text("离线 · 查看帮助"))
                            .font(.system(size: statusSize)).foregroundStyle(TalosPalette.muted)
                    }
                    .frame(minHeight: 20)
                }
                .multilineTextAlignment(.leading).frame(maxWidth: .infinity, alignment: .leading)
                Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(TalosPalette.muted)
                    .frame(width: 17).accessibilityHidden(true)
            }
            .padding(.vertical, 10).frame(minHeight: 79).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(account.isRefreshing)
        .accessibilityIdentifier("computers.item")
    }
}
#endif

#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

@MainActor
struct ProfileView: View {
    @Environment(\.locale) private var locale
    @Environment(\.dismiss) private var dismiss
    @State private var confirmingLogout = false
    @State private var showingSettings: Bool
    @State private var store: SettingsStore
    let account: AccountCoordinator
    let serviceName: String

    init(account: AccountCoordinator, serviceName: String, computer: Computer, openSettings: Bool = false,
         factory: @escaping (Computer) -> any ComputerSettingsServing) {
        self.account = account
        self.serviceName = serviceName
        _store = State(initialValue: SettingsStore(computer: computer, factory: factory))
        _showingSettings = State(initialValue: openSettings)
    }

    var body: some View {
        AccountPage(title: talosLocalized("个人中心", locale: locale), isRoot: true) {
            if let user = account.credential?.account {
                VStack(spacing: 0) {
                    AccountAvatar(name: user.username, size: 78)
                        .overlay(Circle().stroke(TalosPalette.line).padding(-4))
                        .padding(.bottom, 15)
                    Text(verbatim: user.username).font(.title2.weight(.semibold)).tracking(-0.5)
                    Text(verbatim: "Talos Cloud").font(.subheadline).foregroundStyle(TalosPalette.muted)
                        .padding(.top, 7)
                }
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity)
                .padding(.top, 25)
                .padding(.bottom, 39)
            }
            NavigationLink {
                UsageView(account: account, store: store)
            } label: {
                UsageSummary(store: store)
            }
            .accessibilityIdentifier("profile.usage")
            .padding(.bottom, 24)
            AccountGroup {
                Button {
                    dismiss()
                    account.showDirectory()
                } label: {
                    AccountRow("我的设备", icon: "desktopcomputer") { OnlineCount(account: account) }
                }
                AccountDivider()
                ServiceLink(account: account, serviceName: serviceName)
                AccountDivider()
                Button { showingSettings = true } label: {
                    AccountRow("设置", icon: "gearshape") { EmptyView() }
                }
                .accessibilityIdentifier("profile.settings")
            }
            Button("退出登录", role: .destructive) { confirmingLogout = true }
                .font(.subheadline)
                .foregroundStyle(TalosPalette.muted)
                .frame(maxWidth: .infinity, minHeight: 44)
                .padding(.top, 24)
                .logoutAlert($confirmingLogout, account)
        }
        .navigationDestination(isPresented: $showingSettings) {
            SettingsView(account: account, serviceName: serviceName, store: store)
        }
        .task(id: account.sessionReady) {
            guard account.sessionReady else { return }
            account.refreshHosts()
            await store.loadUsage()
        }
    }
}

private struct OnlineCount: View {
    let account: AccountCoordinator

    var body: some View {
        if account.isRefreshing {
            ProgressView()
        } else if account.directoryError {
            Text("状态未知")
        } else {
            Text("\(account.computers.filter(\.available).count) 台在线")
        }
    }
}

struct ServiceLink: View {
    let account: AccountCoordinator
    let serviceName: String
    @State private var reachable: Bool?

    var body: some View {
        NavigationLink {
            ServiceDetails(account: account, serviceName: serviceName)
        } label: {
            AccountRow("连接服务", icon: "cloud") {
                if let reachable {
                    Text(reachable ? "已连接" : "已断开")
                } else {
                    ProgressView()
                }
            }
        }
        .accessibilityIdentifier("settings.service")
        .task(id: account.sessionReady) {
            guard account.sessionReady else { return }
            reachable = nil
            let result = (try? await account.checkConnection()) != nil
            if !Task.isCancelled { reachable = result }
        }
    }
}

struct ServiceDetails: View {
    let account: AccountCoordinator
    let serviceName: String
    var standalone = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @State private var check = UUID()
    @State private var reachable: Bool?

    var body: some View {
        List {
            Section {
                HStack(spacing: 12) {
                    TalosPortrait(size: 42, cornerRadius: 12)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: "Talos Connections").font(.headline)
                        Text(serviceName).accessibilityLabel("连接服务").accessibilityValue(Text(verbatim: serviceName)).font(.subheadline).foregroundStyle(TalosPalette.muted)
                    }
                }
                if let reachable {
                    if reachable {
                        Label("服务可用", systemImage: "checkmark.circle")
                    } else {
                        Label("连接服务暂时不可用，请检查网络连接。", systemImage: "exclamationmark.triangle")
                    }
                    Button("重新检查状态") { check = UUID() }
                } else {
                    ProgressView("正在检查连接")
                }
            }
            .listRowBackground(TalosPalette.panel)
            Section {
                LabeledContent {
                    OnlineCount(account: account)
                } label: {
                    Label("我的设备", systemImage: "laptopcomputer")
                }
                if !account.directoryError {
                    ForEach(account.computers) { computer in
                        LabeledContent {
                            Text(computer.available ? "在线" : "离线")
                        } label: {
                            Text(computer.name)
                        }
                    }
                }
                Button("选择电脑") { account.showDirectory() }
            } footer: {
                Text("唤醒电脑，确认已联网。在 Talos Desktop 上登录同一账号，然后重新检查状态。")
            }
            .listRowBackground(TalosPalette.panel)
        }
        .preferencesStyle()
        .navigationTitle("连接服务")
        .toolbar { if standalone { Button("完成") { dismiss() } } }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { check = UUID() }
        }
        .task(id: check) {
            reachable = nil
            account.refreshHosts()
            let result = (try? await account.checkConnection()) != nil
            if !Task.isCancelled { reachable = result }
        }
    }
}
#endif

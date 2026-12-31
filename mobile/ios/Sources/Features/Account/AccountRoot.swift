#if os(iOS)
import TalosModels
import SwiftUI

public struct AccountDestination {
    public let credential: Credential
    public let computer: Computer
    public let ready: Bool
    public let chooseComputer: () -> Void
    public let profile: () -> Void
    public let settings: () -> Void
    public let serviceDetails: () -> Void
    public let unauthorized: () -> Void
    public let unavailable: () -> Void
}

@MainActor
public struct AccountRoot<Home: View>: View {
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL
    private enum Sheet: Int, Identifiable {
        case profile, settings, service
        var id: Int { rawValue }
    }
    @State private var sheet: Sheet?
    private let settings: (Computer, Credential) -> any ComputerSettingsServing
    @State private var confirmingLogout = false
    private let account: AccountCoordinator
    private let serviceName: String
    private let workspace: (AccountDestination) -> Home

    public init(account: AccountCoordinator, serviceName: String,
                settings: @escaping (Computer, Credential) -> any ComputerSettingsServing,
                @ViewBuilder workspace: @escaping (AccountDestination) -> Home) {
        self.account = account
        self.serviceName = serviceName
        self.workspace = workspace
        self.settings = settings
    }

    public var body: some View {
        Group {
            switch account.phase {
            case .directory:
                ComputerDirectory(account: account, serviceName: serviceName) { confirmingLogout = true }
            case .home:
                if let user = account.credential, let computer = account.selected {
                    home(user, computer, scope: account.sessionEpoch)
                }
            default:
                AuthorizationView(account: account, serviceName: serviceName, open: openBrowser, onLogout: { confirmingLogout = true })
            }
        }
        .disabled(account.verifying)
        .overlay {
            if account.verifying {
                ProgressView("正在检查连接").padding(24).background(.regularMaterial, in: RoundedRectangle(cornerRadius: 24))
            }
        }
        .logoutAlert($confirmingLogout, account)
        .task { if account.phase == .starting { account.restore() } }
        .onChange(of: scenePhase) { _, value in
            if value != .inactive { account.setForeground(value == .active) }
        }
        .onChange(of: account.phase) { _, value in
            if value != .home { sheet = nil }
        }
        .privacySensitive()
        .overlay { if scenePhase != .active { Color(uiColor: .systemBackground).ignoresSafeArea() } }
    }

    private func openBrowser(_ url: URL) async -> Bool {
        await withCheckedContinuation { continuation in
            openURL(url) { accepted in continuation.resume(returning: accepted) }
        }
    }

    private func home(_ user: Credential, _ computer: Computer, scope: UUID) -> some View {
        workspace(AccountDestination(
            credential: user, computer: computer, ready: account.sessionReady,
            chooseComputer: account.showDirectory, profile: { sheet = .profile },
            settings: { sheet = .settings }, serviceDetails: { sheet = .service },
            unauthorized: { if scope == account.sessionEpoch { account.expireSession() } },
            unavailable: { if scope == account.sessionEpoch { account.showDirectory() } }
        ))
        .id(scope)
        .fullScreenCover(item: $sheet) { route in
            NavigationStack {
                if route == .service {
                    ServiceDetails(account: account, serviceName: serviceName, standalone: true)
                } else {
                    ProfileView(account: account, serviceName: serviceName, computer: computer,
                                openSettings: route == .settings) { settings($0, user) }
                }
            }
            .talosAppearance()
            .disabled(account.verifying)
            .privacySensitive()
            .overlay { if scenePhase != .active { Color(uiColor: .systemBackground).ignoresSafeArea() } }
        }
    }
}

extension View {
    @MainActor func logoutAlert(_ visible: Binding<Bool>, _ account: AccountCoordinator) -> some View {
        alert("退出登录？", isPresented: visible) {
            Button("取消", role: .cancel) {}
            Button("退出登录", role: .destructive) { account.signOut() }
        } message: {
            Text("本机上的草稿会被清除，电脑上的任务会继续运行。")
        }
    }
}
#endif

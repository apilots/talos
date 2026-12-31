import TalosModels
import TalosUI
import AccountFeature
import SessionsFeature
import SessionStorage
import SwiftUI
import TalosSDK

@main
@MainActor
struct TalosApp: App {
    static let loginProfile = BrowserLoginProfile(clientName: "Talos iOS", host: "cloud.talos.love")
    private let connections: TalosClient
    @State private var account: AccountCoordinator

    init() {
        let connections = TalosClient(profile: Self.loginProfile)
        self.connections = connections
        _account = State(initialValue: AccountCoordinator(
            service: connections,
            vault: KeychainVault(origin: HTTPClient.production),
            clearDrafts: SessionDraftStore.removeAll(userID:)
        ))
    }

    var body: some Scene {
        WindowGroup {
            AccountRoot(account: account, serviceName: HTTPClient.production.host() ?? "",
                        settings: { connections.gateway(for: $0, credential: $1) }) { destination in
                let user = destination.credential
                let computer = destination.computer
                let management = { (owner: Computer) in
                    GatewaySessionManager(api: connections.gateway(for: owner, credential: user).api,
                                          userID: user.account.id, nodeID: owner.id)
                }
                SessionHomeView(
                    service: connections.gateway(for: computer, credential: user),
                    management: management(computer),
                    drafts: SessionDraftStore(userID: user.account.id, computerID: computer.id),
                    displayName: computer.name,
                    initials: String(user.account.username.prefix(2)).uppercased(),
                    onSelectComputer: destination.chooseComputer, onAccount: destination.profile,
                    onUnauthorized: destination.unauthorized, onUnavailable: destination.unavailable,
                    computers: HomeComputers(
                        current: computer, entries: account.computers,
                        refreshing: account.isRefreshing, failed: account.directoryError,
                        refresh: account.refreshHosts, select: account.switchHost,
                        settings: destination.settings, connection: destination.serviceDetails,
                        management: management
                    ) { owner in
                        (connections.gateway(for: owner, credential: user),
                         SessionDraftStore(userID: user.account.id, computerID: owner.id))
                    }
                )
                .environment(\.sessionReady, destination.ready)
            }
            .talosLanguage()
            .talosAppearance()
        }
    }
}

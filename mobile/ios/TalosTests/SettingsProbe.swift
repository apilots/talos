#if targetEnvironment(simulator)
@testable import AccountFeature
import SwiftUI
import TalosModels
import TalosSDK
import XCTest

extension LiveConnectionsTests {
    func checkSettings(credential: Credential, computer: Computer, gateway: GatewayClient,
                       account: AccountCoordinator, run: String) async throws {
        let origin = "connections.talos.love"
        let epoch = account.sessionEpoch
        guard credential == account.credential, computer.id == account.selected?.id else {
            throw ServiceError.forbidden
        }
        let store = SettingsStore(computer: computer) { _ in gateway }
        await store.loadUsage()
        await store.loadPolicy()
        await store.loadIdentity()
        guard case .loaded(let usage) = store.usage, usage.days.count == 28,
              case .loaded = store.policy, case .loaded = store.identity else {
            throw ServiceError.invalidResponse
        }
        try await render("profile", run: run) {
            NavigationStack { ProfileView(account: account, serviceName: origin, computer: computer) { _ in gateway } }
        }
        func detail<Content: View>(@ViewBuilder _ content: @escaping () -> Content) -> some View {
            NavigationStack(path: .constant([true])) {
                Color.clear.navigationDestination(for: Bool.self) { _ in content() }
            }
        }
        try await render("settings", run: run) {
            detail { SettingsView(account: account, serviceName: origin, store: store) }
        }
        try await render("appearance", run: run) { detail { AppearanceSettingsView() } }
        try await render("service", run: run) {
            detail { ServiceDetails(account: account, serviceName: origin) }
        }
        for weekly in [false, true] {
            try await render(weekly ? "usage-weekly" : "usage", run: run) {
                detail { UsageView(account: account, store: store, weekly: weekly) }
            }
        }
        try await render("follow-up", run: run) {
            detail { FollowUpView(account: account, store: store) }
        }
        try await render("instructions", run: run) {
            detail { InstructionsView(account: account, store: store) }
        }
        XCTAssertEqual(account.sessionEpoch, epoch)
        XCTAssertEqual(account.selected?.id, computer.id)
    }
}
#endif

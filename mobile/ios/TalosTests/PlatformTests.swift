import Security
import TalosModels
@testable import TalosUI
import UIKit
import XCTest
@testable import Talos

final class PlatformTests: XCTestCase {
    @MainActor
    func testKeychainUpdateAndOriginIsolation() async throws {
        let origin = try XCTUnwrap(URL(string: "https://\(UUID().uuidString).invalid"))
        let other = try XCTUnwrap(URL(string: "https://\(UUID().uuidString).invalid"))
        let vault = KeychainVault(origin: origin)
        defer { try? vault.clear() }
        let user = Account(id: "fixture", username: "Fixture")
        XCTAssertNil(try vault.read())
        try vault.save(Credential(account: user, token: "first"))
        XCTAssertNil(try KeychainVault(origin: other).read())
        let second = Credential(account: user, token: "second")
        try vault.save(second)
        XCTAssertEqual(try KeychainVault(origin: origin).read(), second)

        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: origin.absoluteString,
            kSecReturnAttributes as String: true
        ]
        var result: CFTypeRef?
        XCTAssertEqual(SecItemCopyMatching(query as CFDictionary, &result), errSecSuccess)
        let attributes = try XCTUnwrap(result as? [String: Any])
        XCTAssertEqual(attributes[kSecAttrAccessible as String] as? String,
                       kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String)
        XCTAssertNotEqual(attributes[kSecAttrSynchronizable as String] as? Bool, true)

        try vault.clear()
        XCTAssertNil(try vault.read())
    }

    @MainActor
    func testSwarmBoardClosesWhenSelectingAnotherPill() {
        let dock = ActivityDock()
        for kind in [ActivityDock.Kind.children, .goal, .loop, .queue] {
            dock.binding(for: .swarm).wrappedValue = true
            dock.swarmBoardTaskID = "one"
            dock.binding(for: kind).wrappedValue = true
            XCTAssertNil(dock.swarmBoardTaskID)
            dock.dismiss(.swarm)
            XCTAssertTrue(dock.binding(for: kind).wrappedValue)
        }
    }

    @MainActor
    func testAppPortrait() async {
        XCTAssertNotNil(UIImage(named: "TalosPortrait"))
    }
}

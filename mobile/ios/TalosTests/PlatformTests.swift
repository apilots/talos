import Security
import TalosModels
@testable import TalosUI
import UIKit
import XCTest
@testable import Talos

final class PlatformTests: XCTestCase {
    @MainActor
    func testMobileLoginProfile() {
        let profile = TalosApp.loginProfile
        XCTAssertEqual(profile.clientKind, .mobile)
        XCTAssertEqual(profile.clientName, "Talos iOS")
        XCTAssertEqual(profile.host, "cloud.talos.love")
    }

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

    func testCameraPermissionDescription() throws {
        let purpose = try XCTUnwrap(Bundle.main.object(forInfoDictionaryKey: "NSCameraUsageDescription") as? String)
        XCTAssertFalse(purpose.isEmpty)
    }

    @MainActor
    func testProviderArtwork() throws {
        XCTAssertNotNil(UIImage(named: "TalosPortrait"))
        for (id, name) in [("codex", "ProviderCodex"), ("claude", "ProviderClaude"),
                           ("pi", "ProviderPi"), ("antigravity", "ProviderAntigravity")] {
            XCTAssertEqual(ProviderIcon(id: id, size: 24).artwork, name)
            let light = try XCTUnwrap(UIImage(named: name, in: .main, compatibleWith: .init(userInterfaceStyle: .light)))
            let dark = try XCTUnwrap(UIImage(named: name, in: .main, compatibleWith: .init(userInterfaceStyle: .dark)))
            if id == "pi" || id == "codex" {
                XCTAssertNotEqual(light.pngData(), dark.pngData(), name)
            }
        }
        XCTAssertNil(ProviderIcon(id: "unknown", size: 24).artwork)
    }
}

#if targetEnvironment(simulator)
import SwiftUI
@testable import SessionsFeature

extension PlatformTests {
    @MainActor
    func testCommandReplacementSurvivesEditorDisable() async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let previous = scene.keyWindow
        let window = UIWindow(windowScene: scene)
        defer { window.isHidden = true; previous?.makeKey() }
        var committed = "Check /compact"
        func input(_ draft: String, disabled: Bool) -> some View {
            ComposerTextView(text: draft, identifier: "command-test", selection: .init(),
                             change: { value, _, _ in committed = value }, handleKey: { _ in false })
                .disabled(disabled)
        }
        let host = UIHostingController(rootView: input(committed, disabled: false))
        window.rootViewController = host
        window.makeKeyAndVisible()
        window.layoutIfNeeded()
        func findEditor(_ view: UIView) -> UITextView? {
            if let editor = view as? UITextView { return editor }
            for child in view.subviews {
                if let editor = findEditor(child) { return editor }
            }
            return nil
        }
        let editor = try XCTUnwrap(findEditor(host.view))
        XCTAssertTrue(editor.becomeFirstResponder())
        committed = "Check "
        host.rootView = input(committed, disabled: true)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertFalse(editor.isEditable)
        XCTAssertEqual(editor.text, "Check ")
        XCTAssertEqual(committed, "Check ")
    }
}
#endif

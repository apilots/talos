import TalosModels
@testable import SessionsFeature
import SessionStorage
import AccountFeature
import Foundation
import os
import TalosSDK
import Testing

/// A local Connections substitute. Only the expected origin, actor, route and sequence succeed.
private final class Gateway: URLProtocol, @unchecked Sendable {
    static let user = #"{"user_id":"owner","username":"Mina","disabled":false}"#
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, url.host == "integration.invalid" else { return fail() }
        let token = request.value(forHTTPHeaderField: "Authorization")
        let target = request.value(forHTTPHeaderField: "x-talos-computer")
        let payload: String
        switch (request.httpMethod, url.path, token, target) {
        case ("GET", "/health", nil, nil):
            return reply(#"{"status":"healthy","service":"talos-connections","auth_enabled":true,"cloud_auth_url":"https://cloud.talos.love"}"#)
        case ("GET", "/v1/capabilities", nil, nil):
            payload = #"{"relay":true}"#
        case ("POST", "/v1/auth/login/start", nil, nil):
            payload = #"{"login_id":"one","login_url":"https://cloud.talos.love/login","user_code":"TEST","interval_ms":1000,"expires_at_ms":100000}"#
        case ("GET", "/v1/auth/login/status", nil, nil) where url.query == "login_id=one":
            payload = #"{"status":"authenticated","user":\#(Self.user),"access_token":"test","token_type":"Bearer"}"#
        case ("GET", "/v1/user", "Bearer test", nil):
            Self.verifications.withLock { $0 += 1 }
            payload = #"{"user":\#(Self.user)}"#
        case ("GET", "/v1/computers", "Bearer test", nil):
            payload = #"{"data":[{"nodeId":"mac","displayName":"Mac","available":true}]}"#
        case ("GET", "/v1/sessions", "Bearer test", "mac"):
            payload = #"{"sessions":[{"id":"s","userId":"owner","nodeId":"mac","title":"Hello","lastActivity":3000,"providerKind":"codex","hasActiveTurn":false}]}"#
        case ("GET", "/v1/sessions/s/history", "Bearer test", "mac"):
            payload = #"{"historyGeneration":1,"data":[]}"#
        case ("GET", "/v1/sessions/s/active-turn", "Bearer test", "mac"):
            let running = Self.started.withLock { $0 }
            let resumed = Self.verifications.withLock { $0 > 1 }
            let sequence = resumed ? 3 : 1
            let text = resumed ? "Hello! Catch" : "Hello"
            let turn = #"{"identity":{"sessionId":"s","turnId":"t"},"state":"running","lastEventId":"e\#(sequence)","lastEventSeq":\#(sequence),"messages":[{"messageId":"m","turnId":"t","role":"agent","blocks":[{"blockId":"b","content":{"type":"assistantText","data":{"text":"\#(text)"}}}]}]}"#
            payload = #"{"historyGeneration":1,"lastCompletedEventSeq":0,"activeTurn":\#(running ? turn : "null")}"#
        case ("POST", "/v1/turns/start", "Bearer test", "mac"):
            guard let fields = body(), fields["providerKind"] == nil,
                  fields["nodeId"] as? String == "mac", fields["sessionId"] as? String == "s",
                  let id = fields["clientRequestId"] as? String,
                  id == request.value(forHTTPHeaderField: "idempotency-key") else { return fail() }
            Self.started.withLock { $0 = true }
            payload = #"{"sessionId":"s","turnId":"t","status":"accepted"}"#
        case ("GET", "/v1/sessions/s/events", "Bearer test", "mac"):
            let resumed = Self.verifications.withLock { $0 > 1 }
            guard url.query == (resumed ? "after_event_id=e3" : "after_event_id=e1") else { return fail() }
            let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil,
                                           headerFields: ["Content-Type": "text/event-stream"])!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            func frame(_ seq: Int, _ text: String) -> String {
                let delta = #"{"eventId":"e\#(seq)","eventSeq":\#(seq),"event":{"type":"agent","data":{"identity":{"sessionId":"s","turnId":"t"},"payload":{"type":"messageBlockDelta","data":{"messageId":"m","blockId":"b","delta":{"type":"text","data":"\#(text)"}}}}}}"#
                return "event: timeline/message/block/delta\ndata: \(delta)\n\n"
            }
            // The reconnect overlaps the last block delta already included in the new baseline.
            let event = resumed ? frame(3, " Catch") + frame(4, " up") : frame(2, "!")
            client?.urlProtocol(self, didLoad: Data(event.utf8))
            return
        case ("POST", "/v1/auth/logout", "Bearer test", nil):
            payload = #"{"success":true}"#
        default: return fail()
        }
        reply(#"{"status":"success","data":\#(payload)}"#)
    }

    private func body() -> [String: Any]? {
        if let data = request.httpBody { return try? JSONSerialization.jsonObject(with: data) as? [String: Any] }
        guard let stream = request.httpBodyStream else { return nil }
        stream.open()
        defer { stream.close() }
        return try? JSONSerialization.jsonObject(with: stream) as? [String: Any]
    }

    private func reply(_ body: String) {
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func fail() { client?.urlProtocol(self, didFailWithError: URLError(.badURL)) }

    static let verifications = OSAllocatedUnfairLock(initialState: 0)
    static let started = OSAllocatedUnfairLock(initialState: false)
}

@MainActor
private final class TestVault: CredentialVault {
    var saved: Credential?
    func read() throws -> Credential? { saved }
    func save(_ credential: Credential) throws { saved = credential }
    func clear() throws { saved = nil }
}

@MainActor
struct OrdinarySessionTests {
    @Test func authorizeSelectResumeSendAndLogout() async throws {
        Gateway.verifications.withLock { $0 = 0 }
        Gateway.started.withLock { $0 = false }
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [Gateway.self]
        let http = HTTPClient(origin: URL(string: "https://integration.invalid")!, configuration: config)
        let vault = TestVault()
        let connections = TalosClient(http: http)
        let account = AccountCoordinator(service: connections, vault: vault,
                                         clearDrafts: { try SessionDraftStore.removeAll(userID: $0, root: root) },
                                         now: { Date(timeIntervalSince1970: 1) }, wait: { _ in })
        account.restore()
        #expect(account.phase == .signedOut)
        account.signIn { $0.host == "cloud.talos.love" }
        func waitUntil(_ ready: () -> Bool) async throws {
            let deadline = ContinuousClock.now.advanced(by: .seconds(4))
            while !ready() {
                try #require(ContinuousClock.now < deadline)
                try await Task.sleep(for: .milliseconds(5))
            }
        }
        try await waitUntil { account.phase != .connecting && account.phase != .waiting }
        try #require(account.phase == .directory)
        account.select(try #require(account.computers.first))
        let computer = try #require(account.selected)
        let identity = try #require(vault.saved)
        let client = connections.gateway(for: computer, credential: identity)
        let drafts = SessionDraftStore(userID: identity.account.id, computerID: computer.id, root: root)
        let scope = SessionScope(service: client, drafts: drafts, computerName: computer.name,
                                 onUnauthorized: account.expireSession, onUnavailable: account.showDirectory)
        let home = SessionListStore(scope: scope)
        await home.reload()
        let session = try #require(home.results.first)
        let conversation = ConversationStore(scope: scope, session: session)
        await conversation.observe()
        conversation.setText("Hi")
        try #require(conversation.canSend)
        await conversation.send()
        try #require(conversation.submittedText == "Hi")
        let reader = Task { await conversation.observe() }
        defer { reader.cancel() }
        try await waitUntil { conversation.snapshot?.messages.last?.text == "Hello!" }
        #expect(conversation.snapshot?.activeTurnID == "t")
        #expect(conversation.provider == "codex")
        let epoch = account.sessionEpoch
        conversation.setText("Keep this draft")
        account.setForeground(false)
        reader.cancel()
        await reader.value
        account.setForeground(true)
        try #require(account.verifying)
        try await waitUntil { !account.verifying }
        try #require(account.phase == .home)
        try #require(account.selected == computer)
        try #require(account.credential?.account.id == identity.account.id)
        #expect(account.sessionEpoch == epoch)
        #expect(Gateway.verifications.withLock { $0 } == 2)

        let resumed = Task { await conversation.observe() }
        defer { resumed.cancel() }
        try await waitUntil { conversation.snapshot?.lastEventID == "e4" }
        #expect(conversation.snapshot?.messages.map(\.text) == ["Hello! Catch up"])
        #expect(conversation.snapshot?.activeTurnID == "t")
        #expect(conversation.draft.text == "Keep this draft")
        account.signOut()
        #expect(!drafts.isCurrent)
        #expect(vault.saved == nil)
        #expect(account.phase == .signedOut)
    }
}

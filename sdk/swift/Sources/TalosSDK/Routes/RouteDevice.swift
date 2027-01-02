import CryptoKit
import Foundation

private extension Data {
    var url64: String {
        base64EncodedString().replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    }

    var keyID: String { "ed25519:" + Data(SHA256.hash(data: self).prefix(16)).url64 }

    init?(url64: String) {
        let padded = url64.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
            + String(repeating: "=", count: (4 - url64.count % 4) % 4)
        guard let value = Data(base64Encoded: padded), value.url64 == url64 else { return nil }
        self = value
    }

    mutating func integer<T: FixedWidthInteger>(_ value: T) {
        Swift.withUnsafeBytes(of: value.bigEndian) { append(contentsOf: $0) }
    }

    mutating func text(_ fields: String...) {
        for field in fields {
            integer(UInt32(field.utf8.count))
            append(contentsOf: field.utf8)
        }
    }
}

extension URLRequest {
    func computerBinding(body: Data? = nil) throws -> String {
        guard let url, let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let httpMethod else { throw RouteError(.operationNotAllowed) }
        var digest = SHA256()
        let path = parts.percentEncodedPath + (parts.percentEncodedQuery.map { "?" + $0 } ?? "")
        func header(_ field: String) -> Data {
            Data((value(forHTTPHeaderField: field)?.trimmingCharacters(in: .whitespaces) ?? "").utf8)
        }
        for field in [Data(httpMethod.uppercased().utf8), Data(path.utf8), body ?? httpBody ?? Data(),
                      header("Content-Type"), header("Range")] {
            withUnsafeBytes(of: UInt64(field.count).bigEndian) { digest.update(bufferPointer: $0) }
            digest.update(data: field)
        }
        return "v2:" + Data(digest.finalize()).url64
    }
}

public protocol NativeDeviceSigner: Sendable {
    func signNative(computerID: String, deviceKeyID: String, binding: String) async throws -> String
}

public protocol ComputerRequestPlatform: RoutePlatformProvider, NativeDeviceSigner {
    func trustsHost(computerID: String, origin: String, keyRef: String, kind: RouteKind) -> Bool
}

/// Origin or allocation zone and a raw Ed25519 Host key provisioned independently of discovery.
public struct RouteHostPin: Sendable {
    let computerID: String
    private let origin: String?
    private let zone: String?
    let key: Curve25519.Signing.PublicKey

    public init(computerID: String, origin: String, verificationKey: String) throws {
        guard let raw = Data(url64: verificationKey) else { throw RouteError(.hostProofInvalid) }
        key = try Curve25519.Signing.PublicKey(rawRepresentation: raw)
        self.computerID = computerID
        self.origin = origin
        self.zone = nil
    }

    public init(computerID: String, tunnelZone: String, verificationKey: String) throws {
        guard tunnelZone.utf8.count <= 217, !tunnelZone.contains(":"),
              let raw = Data(url64: verificationKey) else { throw RouteError(.hostProofInvalid) }
        try RouteOriginValidator.validateHTTPSOrigin("https://" + tunnelZone, kind: .tunnel)
        key = try Curve25519.Signing.PublicKey(rawRepresentation: raw)
        self.computerID = computerID
        self.origin = nil
        self.zone = tunnelZone
    }

    func matches(_ candidate: String, _ kind: RouteKind) -> Bool {
        if let origin { return origin == candidate }
        guard kind == .tunnel, let zone, candidate.hasSuffix("." + zone) else { return false }
        let label = candidate.dropLast(zone.count + 1)
        return label.hasPrefix("https://tl-") && label.count == 43 &&
            label.suffix(32).allSatisfy { "0123456789abcdef".contains($0) }
    }
}

/// The caller owns secure storage and supplies the approved device and Host keys.
public struct RouteDevice: ComputerRequestPlatform {
    private let loadKey: @Sendable () throws -> Curve25519.Signing.PrivateKey
    let automatic: Bool
    let isCurrent: @Sendable () -> Bool
    private var hosts: [RouteHostPin]
    private let permission: @Sendable () async -> LocalNetworkPermissionState
    private let generation: @Sendable () async -> UInt64

    public init(
        key: Curve25519.Signing.PrivateKey, approvedDeviceKeyID: String, hosts: [RouteHostPin],
        permission: @escaping @Sendable () async -> LocalNetworkPermissionState = { .verificationUnavailable },
        generation: @escaping @Sendable () async -> UInt64 = { 0 }
    ) throws {
        guard key.publicKey.rawRepresentation.keyID == approvedDeviceKeyID else { throw RouteError(.unauthenticated) }
        self.loadKey = { key }
        self.automatic = false
        self.isCurrent = { true }
        self.hosts = hosts
        self.permission = permission
        self.generation = generation
    }

    init(
        loadKey: @escaping @Sendable () throws -> Curve25519.Signing.PrivateKey,
        network: DeviceNetwork, isCurrent: @escaping @Sendable () -> Bool = { true }
    ) {
        self.loadKey = loadKey
        self.automatic = true
        self.isCurrent = isCurrent
        self.hosts = []
        self.permission = { network.permission }
        self.generation = { network.generation }
    }

    func pinned(to descriptor: RouteEndpointDescriptor, resolve: ResolveComputerRouteResponse) throws -> RouteDevice {
        guard automatic, let origin = descriptor.origin, let key = resolve.hostVerificationKey,
              let pin = try? RouteHostPin(computerID: resolve.computerId, origin: origin, verificationKey: key),
              pin.key.rawRepresentation.keyID == descriptor.hostKeyRef else {
            throw RouteError(.hostProofInvalid, routeKind: descriptor.kind)
        }
        var verifier = self
        verifier.hosts = [pin]
        return verifier
    }

    private func identifier(_ key: Curve25519.Signing.PrivateKey) -> String {
        let raw = key.publicKey.rawRepresentation
        return automatic ? "ed25519-pub:" + raw.url64 : raw.keyID
    }

    func accessProof(computerID: String, deviceID: String, token: String) async throws -> String {
        let digest = Data(SHA256.hash(data: Data(token.utf8))).url64
        return try await signNative(computerID: computerID, deviceKeyID: deviceID,
                                    binding: "talos.device-access.v1." + digest)
    }

    public func localNetworkPermission() async -> LocalNetworkPermissionState { await permission() }
    public func networkGeneration() async -> UInt64 { await generation() }
    public func deviceKeyID() async throws -> String { try identifier(loadKey()) }

    private func host(_ computerID: String, _ origin: String, _ keyRef: String, _ kind: RouteKind) -> Curve25519.Signing.PublicKey? {
        hosts.first {
            $0.computerID == computerID && $0.matches(origin, kind) && $0.key.rawRepresentation.keyID == keyRef
        }?.key
    }

    public func trustsHost(computerID: String, origin: String, keyRef: String, kind: RouteKind) -> Bool {
        host(computerID, origin, keyRef, kind) != nil
    }

    public func verifyHostProof(
        _ c: RouteSessionChallengeResponse, routeKind: RouteKind, expectedOrigin: String,
        expectedHostKeyRef: String, clientNonce: String, nowUnixSeconds: Int64
    ) async throws -> Bool {
        guard let pin = host(c.computerId, expectedOrigin, expectedHostKeyRef, routeKind),
              c.hostKeyRef == expectedHostKeyRef, c.clientNonce == clientNonce, c.expiresAt > nowUnixSeconds,
              let signature = Data(url64: c.hostProof), signature.count == 64 else { return false }
        var transcript = Data("talos.route.host-challenge.v1\0".utf8)
        transcript.text(c.challengeId, c.clientNonce, expectedOrigin, c.computerId,
                        c.hostIncarnation, c.routeId, routeKind.rawValue)
        transcript.integer(c.bindingRevision)
        transcript.text(c.hostKeyRef)
        transcript.integer(c.expiresAt)
        return pin.isValidSignature(signature, for: transcript)
    }

    public func signNative(computerID: String, deviceKeyID: String, binding: String) async throws -> String {
        let key = try loadKey()
        let id = identifier(key)
        guard deviceKeyID == id else { throw RouteError(.accessRevoked) }
        let time = String(Int64(Date().timeIntervalSince1970))
        let nonce = generateNonce()
        let message = ["talos-native-v2", computerID, id, time, nonce, binding].joined(separator: "\n")
        let signature = try key.signature(for: Data(message.utf8))
        return ["v2", key.publicKey.rawRepresentation.url64, time, nonce, signature.url64].joined(separator: ".")
    }

    public func signSessionCreateProof(_ c: RouteSessionCreateProofContext) async throws -> String {
        let grant = Data(SHA256.hash(data: Data(c.grantToken.utf8))).url64
        let operations = c.requestedOperations.map(\.rawValue)
        var transcript = Data("talos.route.device-session-create.v1\0".utf8)
        transcript.integer(UInt32(1))
        transcript.text(c.challengeId, c.clientNonce, c.computerId, c.hostIncarnation, c.routeId, c.routeKind.rawValue, c.origin)
        transcript.integer(c.bindingRevision)
        transcript.text(c.deviceKeyId, grant, c.targetSessionId)
        transcript.integer(UInt32(operations.count))
        for operation in operations { transcript.text(operation) }
        return try proof(transcript, c.deviceKeyId, c.issuedAt, c.expiresAt, c.nonce, [
            "challengeId": c.challengeId, "clientNonce": c.clientNonce, "computerId": c.computerId,
            "hostIncarnation": c.hostIncarnation, "routeId": c.routeId, "routeKind": c.routeKind.rawValue,
            "origin": c.origin, "bindingRevision": c.bindingRevision, "grantSha256": grant,
            "targetSessionId": c.targetSessionId, "requestedOperations": operations
        ])
    }

    public func signRequestProof(_ c: RouteRequestProofContext) async throws -> String {
        var transcript = Data("talos.route.device-request.v1\0".utf8)
        transcript.integer(UInt32(1))
        transcript.text(c.routeSessionId, c.deviceKeyId, c.computerId, c.routeId, c.routeKind.rawValue, c.origin,
                        c.requestPath, c.operation.rawValue, c.targetSessionId)
        return try proof(transcript, c.deviceKeyId, c.issuedAt, c.expiresAt, c.nonce, [
            "routeSessionId": c.routeSessionId, "computerId": c.computerId, "routeId": c.routeId,
            "routeKind": c.routeKind.rawValue, "origin": c.origin, "requestPath": c.requestPath,
            "operation": c.operation.rawValue, "targetSessionId": c.targetSessionId
        ])
    }

    private func proof(_ transcript: Data, _ deviceID: String, _ issued: Int64, _ expires: Int64,
                       _ nonce: String, _ fields: [String: Any]) throws -> String {
        let key = try loadKey()
        guard deviceID == identifier(key) else { throw RouteError(.accessRevoked) }
        var message = transcript
        message.integer(issued)
        message.integer(expires)
        message.text(nonce)
        var payload = fields
        payload["version"] = 1
        payload["deviceKeyId"] = deviceID
        payload["issuedAt"] = issued
        payload["expiresAt"] = expires
        payload["nonce"] = nonce
        payload["signature"] = try key.signature(for: message).url64
        let encoded = try JSONSerialization.data(withJSONObject: payload, options: [.withoutEscapingSlashes])
        guard encoded.count <= 3072 else { throw RouteError(.operationNotAllowed) }
        return encoded.url64
    }
}

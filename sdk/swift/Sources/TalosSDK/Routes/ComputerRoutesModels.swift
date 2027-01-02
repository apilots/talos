import Foundation
import TalosModels

/// Constants matching `talos-rs/crates/common/types/src/computer_routes/mod.rs`.
public enum ComputerRoutesConstants {
    public static let protocolV1: UInt32 = 1
    public static let lanDirectV1: UInt32 = 1
    public static let nativeControlV1: UInt32 = 1
    public static let maxGrantTTLSeconds: Int64 = 30
    public static let maxSessionTTLSeconds: Int64 = 300
    public static let defaultFreshnessSeconds: Int64 = 15
    public static let maxDescriptorCacheSeconds: Int64 = 30
    public static let maxDemandReservationSeconds: Int64 = 60
    public static let defaultColdProbeBudgetMs: UInt64 = 150
    public static let defaultSuppressionTTLMs: UInt64 = 30_000
    public static let defaultOperationDeadlineMs: UInt64 = 30_000
    public static let headerRouteDraining = "x-talos-route-draining"
}

public enum PublicForwarderKind: String, Codable, Sendable, Equatable, Hashable {
    case native
    case cloudflare
}

public enum RouteKind: String, Codable, Sendable, Equatable, Hashable {
    case native
    case direct
    case tunnel
}

public enum RouteReadiness: String, Codable, Sendable, Equatable, Hashable {
    case wakeable
    case starting
    case ready
    case draining
    case unavailable

    public var exposesDescriptor: Bool { self == .ready }
}

public enum RouteOperation: String, Codable, Sendable, Equatable, Hashable {
    case sessionDetailRead
    case sessionActiveTurnRead
    case sessionQueueRead
    case sessionHistoryRead
    case sessionEventsSubscribe
    case sessionTimelineRecoveryRead
    case computerRequest
}

public enum RouteFailureClass: String, Codable, Sendable, Equatable, Hashable {
    case reachability
    case platformRestriction
    case trustFailure
    case authorizationFailure
    case policyOrContractFailure
}

public enum RouteFailureKind: String, Codable, Sendable, Equatable, Hashable {
    case directUnsupported
    case noLocalRoute
    case connectionRefused
    case reachabilityTimeout
    case transportLostBeforeDispatch
    case osLocalNetworkPermissionDenied
    case platformVerificationUnavailable
    case tlsVerificationFailed
    case hostProofInvalid
    case originOrPeerMismatch
    case redirectRejected
    case unauthenticated
    case accessDenied
    case accessRevoked
    case grantInvalidOrConsumed
    case staleAuthorityEpoch
    case leaseUnavailableOrExpired
    case freshnessExpired
    case operationNotAllowed
    case conflictingRouteMode
    case malformedDiscovery
    case incompatibleProtocolVersion
    case upgradeRequired
    case ambiguousPlatformError

    public var failureClass: RouteFailureClass {
        switch self {
        case .directUnsupported, .noLocalRoute, .connectionRefused,
             .reachabilityTimeout, .transportLostBeforeDispatch:
            return .reachability
        case .osLocalNetworkPermissionDenied, .platformVerificationUnavailable:
            return .platformRestriction
        case .tlsVerificationFailed, .hostProofInvalid, .originOrPeerMismatch, .redirectRejected:
            return .trustFailure
        case .unauthenticated, .accessDenied, .accessRevoked, .grantInvalidOrConsumed,
             .staleAuthorityEpoch, .leaseUnavailableOrExpired, .freshnessExpired:
            return .authorizationFailure
        case .operationNotAllowed, .conflictingRouteMode, .malformedDiscovery,
             .incompatibleProtocolVersion, .upgradeRequired, .ambiguousPlatformError:
            return .policyOrContractFailure
        }
    }

    public var permitsPublicFallback: Bool {
        failureClass == .reachability || failureClass == .platformRestriction
    }

    public var permitsReachabilitySuppression: Bool {
        self == .noLocalRoute || self == .connectionRefused || self == .reachabilityTimeout
    }

    public var permitsPreDispatchWriteFallback: Bool {
        self == .noLocalRoute || self == .connectionRefused
    }
}

public struct RouteError: Error, Sendable, Equatable, CustomStringConvertible {
    public let kind: RouteFailureKind
    public let routeKind: RouteKind?
    public let retryAfterMs: UInt64?
    public let routeDraining: Bool

    public init(
        _ kind: RouteFailureKind,
        routeKind: RouteKind? = nil,
        retryAfterMs: UInt64? = nil,
        routeDraining: Bool = false
    ) {
        self.kind = kind
        self.routeKind = routeKind
        self.retryAfterMs = retryAfterMs
        self.routeDraining = routeDraining
    }

    public var description: String {
        if let routeKind {
            return "RouteError(\(kind.rawValue), route: \(routeKind.rawValue))"
        }
        return "RouteError(\(kind.rawValue))"
    }

    public var serviceError: ServiceError {
        switch kind {
        case .unauthenticated:
            // Alternate-origin (Host) 401 reflects an ephemeral route session/proof rejection,
            // never Cloud bearer expiry.
            if routeKind == .direct || routeKind == .tunnel {
                return .unavailable
            }
            return .unauthorized
        case .accessDenied, .accessRevoked, .operationNotAllowed, .upgradeRequired:
            return .forbidden
        case .noLocalRoute, .connectionRefused, .reachabilityTimeout, .transportLostBeforeDispatch:
            return .network
        case .leaseUnavailableOrExpired, .directUnsupported,
             .osLocalNetworkPermissionDenied, .platformVerificationUnavailable:
            return .unavailable
        case .tlsVerificationFailed, .hostProofInvalid, .originOrPeerMismatch, .redirectRejected,
             .grantInvalidOrConsumed, .staleAuthorityEpoch, .freshnessExpired,
             .conflictingRouteMode, .malformedDiscovery, .incompatibleProtocolVersion,
             .ambiguousPlatformError:
            return .invalidResponse
        }
    }
}

public struct ComputerRouteCapabilities: Codable, Sendable, Equatable {
    public let versions: [UInt32]
    public let lanDirectVersions: [UInt32]
    public let nativeControlVersions: [UInt32]

    public init(versions: [UInt32], lanDirectVersions: [UInt32] = [], nativeControlVersions: [UInt32] = []) {
        self.versions = versions
        self.lanDirectVersions = lanDirectVersions
        self.nativeControlVersions = nativeControlVersions
    }

    private enum CodingKeys: String, CodingKey {
        case versions, lanDirectVersions, nativeControlVersions
    }

    public init(from decoder: Decoder) throws {
        let raw = try decoder.container(keyedBy: DynamicCodingKey.self)
        let allowed: Set<String> = ["versions", "lanDirectVersions", "nativeControlVersions"]
        for key in raw.allKeys where !allowed.contains(key.stringValue) {
            throw RouteError(.malformedDiscovery)
        }
        let box = try decoder.container(keyedBy: CodingKeys.self)
        versions = try box.decode([UInt32].self, forKey: .versions)
        lanDirectVersions = try box.decodeIfPresent([UInt32].self, forKey: .lanDirectVersions) ?? []
        nativeControlVersions = try box.decodeIfPresent([UInt32].self, forKey: .nativeControlVersions) ?? []
    }

    public func validate(relay: Bool) throws -> PublicForwarderKind {
        try validateVersionList(versions, allowEmpty: false)
        try validateVersionList(lanDirectVersions, allowEmpty: true)
        try validateVersionList(nativeControlVersions, allowEmpty: true)
        if !relay && !nativeControlVersions.isEmpty {
            throw RouteError(.conflictingRouteMode)
        }
        return relay ? .native : .cloudflare
    }
}

public struct ClientNegotiationPolicy: Sendable, Equatable {
    public let supportedVersions: [UInt32]
    public let supportedLanDirectVersions: [UInt32]
    public let supportedNativeControlVersions: [UInt32]
    public let allowLegacyNative: Bool
    public let allowStandalone: Bool

    public init(
        supportedVersions: [UInt32],
        supportedLanDirectVersions: [UInt32] = [],
        supportedNativeControlVersions: [UInt32] = [],
        allowLegacyNative: Bool = true,
        allowStandalone: Bool = false
    ) {
        self.supportedVersions = supportedVersions
        self.supportedLanDirectVersions = supportedLanDirectVersions
        self.supportedNativeControlVersions = supportedNativeControlVersions
        self.allowLegacyNative = allowLegacyNative
        self.allowStandalone = allowStandalone
    }

    public static func v1Remote(lanDirect: Bool, nativeControl: Bool = false) -> ClientNegotiationPolicy {
        ClientNegotiationPolicy(
            supportedVersions: [ComputerRoutesConstants.protocolV1],
            supportedLanDirectVersions: lanDirect ? [ComputerRoutesConstants.lanDirectV1] : [],
            supportedNativeControlVersions: nativeControl ? [ComputerRoutesConstants.nativeControlV1] : [],
            allowLegacyNative: true,
            allowStandalone: false
        )
    }
}

public enum NegotiatedRouteMode: Sendable, Equatable {
    case routeAware(
        protocolVersion: UInt32,
        publicForwarder: PublicForwarderKind,
        lanDirectVersion: UInt32?,
        nativeControlVersion: UInt32?
    )
    case legacyNative
    case standalone
}

public func negotiateComputerRoutes(
    relay: Bool,
    advertised: ComputerRouteCapabilities?,
    policy: ClientNegotiationPolicy
) throws -> NegotiatedRouteMode {
    if let caps = advertised {
        let forwarder = try caps.validate(relay: relay)
        guard let version = highestCommon(caps.versions, policy.supportedVersions) else {
            throw RouteError(.incompatibleProtocolVersion)
        }
        let lanVersion = highestCommon(caps.lanDirectVersions, policy.supportedLanDirectVersions)
        let nativeControlVersion = forwarder == .native
            ? highestCommon(caps.nativeControlVersions, policy.supportedNativeControlVersions)
            : nil
        return .routeAware(
            protocolVersion: version,
            publicForwarder: forwarder,
            lanDirectVersion: lanVersion,
            nativeControlVersion: nativeControlVersion
        )
    }
    if relay {
        guard policy.allowLegacyNative else { throw RouteError(.upgradeRequired) }
        return .legacyNative
    }
    guard policy.allowStandalone else { throw RouteError(.upgradeRequired) }
    return .standalone
}

public struct RouteEndpointDescriptor: Codable, Sendable, Equatable {
    public let routeId: String
    public let kind: RouteKind
    public let revision: UInt64
    public let hostIncarnation: String
    public let capabilities: [RouteOperation]
    public let expiresAt: Int64
    public let origin: String?
    public let hostKeyRef: String?

    public init(
        routeId: String, kind: RouteKind, revision: UInt64, hostIncarnation: String,
        capabilities: [RouteOperation], expiresAt: Int64, origin: String? = nil, hostKeyRef: String? = nil
    ) {
        self.routeId = routeId
        self.kind = kind
        self.revision = revision
        self.hostIncarnation = hostIncarnation
        self.capabilities = capabilities
        self.expiresAt = expiresAt
        self.origin = origin
        self.hostKeyRef = hostKeyRef
    }

    public func validate() throws {
        guard !routeId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !hostIncarnation.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              revision > 0, expiresAt > 0 else {
            throw RouteError(.malformedDiscovery, routeKind: kind)
        }
        try validateOperations(capabilities)
        switch kind {
        case .native:
            if origin != nil || hostKeyRef != nil {
                throw RouteError(.conflictingRouteMode, routeKind: kind)
            }
        case .direct, .tunnel:
            guard let origin, let hostKeyRef,
                  !hostKeyRef.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw RouteError(.malformedDiscovery, routeKind: kind)
            }
            try RouteOriginValidator.validateHTTPSOrigin(origin, kind: kind)
        }
    }
}

public struct PublicRouteState: Codable, Sendable, Equatable {
    public let provider: PublicForwarderKind
    public let readiness: RouteReadiness
    public let descriptor: RouteEndpointDescriptor?

    public init(provider: PublicForwarderKind, readiness: RouteReadiness, descriptor: RouteEndpointDescriptor? = nil) {
        self.provider = provider
        self.readiness = readiness
        self.descriptor = descriptor
    }

    public func validate() throws {
        if let descriptor {
            guard readiness.exposesDescriptor else {
                throw RouteError(.malformedDiscovery, routeKind: descriptor.kind)
            }
            try descriptor.validate()
            switch (provider, descriptor.kind) {
            case (.native, .native), (.cloudflare, .tunnel): break
            default: throw RouteError(.conflictingRouteMode, routeKind: descriptor.kind)
            }
        }
    }
}

public struct ResolveComputerRouteRequest: Codable, Sendable, Equatable {
    public let targetSessionId: String
    public let operations: [RouteOperation]
    public let lanDirectVersion: UInt32?
    public let deviceKeyId: String

    public init(targetSessionId: String, operations: [RouteOperation], lanDirectVersion: UInt32?, deviceKeyId: String) {
        self.targetSessionId = targetSessionId
        self.operations = operations
        self.lanDirectVersion = lanDirectVersion
        self.deviceKeyId = deviceKeyId
    }
}

public struct ResolveComputerRouteResponse: Codable, Sendable, Equatable {
    public let computerId: String
    public let authorityEpoch: String
    public let deploymentRevision: UInt64
    public let publicForwarder: PublicRouteState
    public let hostVerificationKey: String?
    public let direct: RouteEndpointDescriptor?
    public let resolvedAt: Int64
    public let expiresAt: Int64

    public init(
        computerId: String, authorityEpoch: String, deploymentRevision: UInt64,
        publicForwarder: PublicRouteState, direct: RouteEndpointDescriptor? = nil,
        resolvedAt: Int64, expiresAt: Int64, hostVerificationKey: String? = nil
    ) {
        self.computerId = computerId
        self.authorityEpoch = authorityEpoch
        self.deploymentRevision = deploymentRevision
        self.publicForwarder = publicForwarder
        self.hostVerificationKey = hostVerificationKey
        self.direct = direct
        self.resolvedAt = resolvedAt
        self.expiresAt = expiresAt
    }

    public func validate(expectedComputerID: String) throws {
        guard computerId == expectedComputerID,
              !authorityEpoch.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              deploymentRevision > 0, resolvedAt > 0, expiresAt > resolvedAt,
              expiresAt - resolvedAt <= ComputerRoutesConstants.maxDescriptorCacheSeconds else {
            throw RouteError(.malformedDiscovery)
        }
        try publicForwarder.validate()
        if let direct {
            guard direct.kind == .direct else {
                throw RouteError(.conflictingRouteMode, routeKind: direct.kind)
            }
            try direct.validate()
        }
    }
}

public struct AcquireRouteDemandRequest: Codable, Sendable, Equatable {
    public let clientRequestId: String
    public let deviceKeyId: String
    public let targetSessionId: String
    public let operations: [RouteOperation]
}

public struct AcquireRouteDemandResponse: Codable, Sendable, Equatable {
    public let demandId: String
    public let computerId: String
    public let readiness: RouteReadiness
    public let expiresAt: Int64
    public let retryAfterMs: UInt64
}

public struct ReleaseRouteDemandResponse: Codable, Sendable, Equatable {
    public let demandId: String
    public let released: Bool
}

public struct IssueRouteGrantRequest: Codable, Sendable, Equatable {
    public let routeId: String
    public let kind: RouteKind
    public let origin: String
    public let hostIncarnation: String
    public let authorityEpoch: String
    public let bindingRevision: UInt64
    public let deploymentRevision: UInt64
    public let deviceKeyId: String
    public let targetSessionId: String
    public let operations: [RouteOperation]
}

public struct IssueRouteGrantResponse: Codable, Sendable, Equatable, CustomStringConvertible, CustomDebugStringConvertible {
    public let grantToken: String
    public let grantId: String
    public let authorityEpoch: String
    public let routeId: String
    public let routeKind: RouteKind
    public let issuedAt: Int64
    public let expiresAt: Int64

    public var description: String { "IssueRouteGrantResponse(grantId: \(grantId), token: [REDACTED])" }
    public var debugDescription: String { description }
}

public struct RouteSessionChallengeRequest: Codable, Sendable, Equatable {
    public let clientNonce: String
    public let intendedOrigin: String
    public let computerId: String
    public let hostIncarnation: String
    public let routeId: String
    public let bindingRevision: UInt64
}

public struct RouteSessionChallengeResponse: Codable, Sendable, Equatable {
    public let challengeId: String
    public let clientNonce: String
    public let computerId: String
    public let hostIncarnation: String
    public let routeId: String
    public let bindingRevision: UInt64
    public let hostKeyRef: String
    public let hostProof: String
    public let expiresAt: Int64
}

public struct CreateRouteSessionRequest: Codable, Sendable, Equatable, CustomStringConvertible, CustomDebugStringConvertible {
    public let challengeId: String
    public let grantToken: String
    public let deviceKeyId: String
    public let deviceProof: String

    public var description: String { "CreateRouteSessionRequest(challengeId: \(challengeId), secrets: [REDACTED])" }
    public var debugDescription: String { description }
}

public struct CreateRouteSessionResponse: Codable, Sendable, Equatable, CustomStringConvertible, CustomDebugStringConvertible {
    public let routeSessionId: String
    public let sessionToken: String
    public let decisionId: String
    public let routeId: String
    public let routeKind: RouteKind
    public let allowedOperations: [RouteOperation]
    public let expiresAt: Int64

    public var description: String { "CreateRouteSessionResponse(id: \(routeSessionId), token: [REDACTED])" }
    public var debugDescription: String { description }
}

/// Canonical HTTPS origin validator matching `talos-rs/crates/common/types/src/computer_routes/origin.rs`.
public enum RouteOriginValidator {
    public static func validateHTTPSOrigin(_ origin: String, kind: RouteKind) throws {
        guard origin.allSatisfy({ $0.isASCII && !($0.asciiValue ?? 0 < 32 || $0 == " ") }),
              origin.hasPrefix("https://"),
              !origin.hasSuffix("/"), !origin.hasSuffix(":"),
              !origin.contains("\\"), !origin.contains("%"), !origin.contains("@"),
              !origin.contains("?"), !origin.contains("#") else {
            throw RouteError(.originOrPeerMismatch, routeKind: kind)
        }
        guard let components = URLComponents(string: origin),
              components.scheme == "https",
              components.user == nil, components.password == nil,
              components.path.isEmpty, components.query == nil, components.fragment == nil,
              let host = components.host, !host.isEmpty else {
            throw RouteError(.originOrPeerMismatch, routeKind: kind)
        }
        if let port = components.port {
            guard port != 0, port != 443 else {
                throw RouteError(.originOrPeerMismatch, routeKind: kind)
            }
        }

        let authority = String(origin.dropFirst("https://".count))
        let rawHost: String
        let rawPort: String?
        if authority.hasPrefix("["), let end = authority.firstIndex(of: "]") {
            rawHost = String(authority[authority.index(after: authority.startIndex)..<end])
            let afterBracket = authority.index(after: end)
            if afterBracket < authority.endIndex {
                guard authority[afterBracket] == ":" else {
                    throw RouteError(.originOrPeerMismatch, routeKind: kind)
                }
                rawPort = String(authority[authority.index(after: afterBracket)...])
            } else {
                rawPort = nil
            }
        } else if let colon = authority.firstIndex(of: ":") {
            rawHost = String(authority[..<colon])
            rawPort = String(authority[authority.index(after: colon)...])
        } else {
            rawHost = authority
            rawPort = nil
        }
        if let rawPort {
            guard !rawPort.isEmpty, rawPort.allSatisfy({ $0.isASCII && $0.isNumber }),
                  !rawPort.hasPrefix("0"), let parsedPort = UInt16(rawPort),
                  parsedPort != 0, parsedPort != 443, String(parsedPort) == rawPort else {
                throw RouteError(.originOrPeerMismatch, routeKind: kind)
            }
        }

        if let ipv4 = parseCanonicalIPv4(rawHost) {
            guard kind == .direct, isApprovedPrivateIPv4(ipv4) else {
                throw RouteError(.originOrPeerMismatch, routeKind: kind)
            }
            return
        }
        if authority.hasPrefix("[") {
            guard kind == .direct, isApprovedPrivateIPv6(rawHost) else {
                throw RouteError(.originOrPeerMismatch, routeKind: kind)
            }
            return
        }
        if looksLikeIPv4OrNumeric(rawHost) {
            throw RouteError(.originOrPeerMismatch, routeKind: kind)
        }
        try validateDNSHostname(rawHost, kind: kind)
    }

    /// Returns true only when `origin` is a valid `.direct` HTTPS origin whose host is a
    /// canonical private IPv4 or ULA IPv6 literal (immune to DNS rebinding).
    public static func isApprovedDirectIPLiteral(_ origin: String) -> Bool {
        guard (try? validateHTTPSOrigin(origin, kind: .direct)) != nil else { return false }
        let authority = String(origin.dropFirst("https://".count))
        if authority.hasPrefix("["), let end = authority.firstIndex(of: "]") {
            let rawHost = String(authority[authority.index(after: authority.startIndex)..<end])
            return isApprovedPrivateIPv6(rawHost)
        }
        let rawHost = authority.split(separator: ":", maxSplits: 1).first.map(String.init) ?? authority
        guard let ipv4 = parseCanonicalIPv4(rawHost) else { return false }
        return isApprovedPrivateIPv4(ipv4)
    }

    private static func looksLikeIPv4OrNumeric(_ host: String) -> Bool {
        var addr = in_addr()
        if host.withCString({ inet_aton($0, &addr) }) != 0 {
            return true
        }
        if let last = host.split(separator: ".", omittingEmptySubsequences: false).last, !last.isEmpty {
            if last.allSatisfy({ $0.isASCII && $0.isNumber }) { return true }
            if last.hasPrefix("0x") || last.hasPrefix("0X") { return true }
        }
        return false
    }

    private static func parseCanonicalIPv4(_ host: String) -> (UInt8, UInt8, UInt8, UInt8)? {
        let parts = host.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 4 else { return nil }
        var octets: [UInt8] = []
        for part in parts {
            guard !part.isEmpty, part.allSatisfy(\.isASCII), part.allSatisfy(\.isNumber),
                  !(part.count > 1 && part.first == "0"),
                  let val = UInt8(part) else { return nil }
            octets.append(val)
        }
        return (octets[0], octets[1], octets[2], octets[3])
    }

    private static func isApprovedPrivateIPv4(_ ip: (UInt8, UInt8, UInt8, UInt8)) -> Bool {
        if ip.0 == 10 { return true }
        if ip.0 == 172 && (16...31).contains(ip.1) { return true }
        if ip.0 == 192 && ip.1 == 168 { return true }
        return false
    }

    private static func isApprovedPrivateIPv6(_ raw: String) -> Bool {
        var addr = in6_addr()
        guard raw.withCString({ inet_pton(AF_INET6, $0, &addr) }) == 1 else { return false }
        var buf = [CChar](repeating: 0, count: Int(INET6_ADDRSTRLEN))
        guard inet_ntop(AF_INET6, &addr, &buf, socklen_t(INET6_ADDRSTRLEN)) != nil else { return false }
        let canonical = String(cString: buf).lowercased()
        guard raw == canonical else { return false }
        let bytes = withUnsafeBytes(of: addr) { Array($0) }
        guard bytes.count == 16 else { return false }
        let first = (UInt16(bytes[0]) << 8) | UInt16(bytes[1])
        let isULA = (first & 0xfe00) == 0xfc00
        let isLinkLocal = (first & 0xffc0) == 0xfe80
        let isIPv4Mapped = bytes[0..<10].allSatisfy { $0 == 0 } && bytes[10] == 0xff && bytes[11] == 0xff
        return isULA && !isLinkLocal && !isIPv4Mapped
    }

    private static func validateDNSHostname(_ host: String, kind: RouteKind) throws {
        guard host.count <= 253, host.contains("."),
              host != "localhost", !host.hasSuffix(".localhost"),
              host != "metadata.google.internal" else {
            throw RouteError(.originOrPeerMismatch, routeKind: kind)
        }
        for label in host.split(separator: ".", omittingEmptySubsequences: false) {
            guard !label.isEmpty, label.count <= 63,
                  !label.hasPrefix("-"), !label.hasSuffix("-"),
                  label.allSatisfy({ ($0 >= "a" && $0 <= "z") || ($0 >= "0" && $0 <= "9") || $0 == "-" }) else {
                throw RouteError(.originOrPeerMismatch, routeKind: kind)
            }
        }
    }
}

private func validateVersionList(_ versions: [UInt32], allowEmpty: Bool) throws {
    if !allowEmpty && versions.isEmpty { throw RouteError(.malformedDiscovery) }
    var seen = Set<UInt32>()
    for version in versions {
        if version == 0 || !seen.insert(version).inserted {
            throw RouteError(.malformedDiscovery)
        }
    }
}

private func validateOperations(_ operations: [RouteOperation]) throws {
    guard !operations.isEmpty, Set(operations).count == operations.count else {
        throw RouteError(.malformedDiscovery)
    }
}

private func highestCommon(_ advertised: [UInt32], _ supported: [UInt32]) -> UInt32? {
    advertised.filter { supported.contains($0) }.max()
}

private struct DynamicCodingKey: CodingKey {
    var stringValue: String
    var intValue: Int? { nil }
    init?(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { nil }
}

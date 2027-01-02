package love.talos.sdk

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import java.io.IOException
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress

const val COMPUTER_ROUTES_PROTOCOL_V1: Int = 1
const val LAN_DIRECT_PROTOCOL_V1: Int = 1
const val NATIVE_CONTROL_PROTOCOL_V1: Int = 1
const val MAX_ROUTE_GRANT_TTL_SECS: Long = 30L
const val MAX_ROUTE_SESSION_TTL_SECS: Long = 300L
const val MAX_ROUTE_DESCRIPTOR_CACHE_SECS: Long = 30L
const val HEADER_ROUTE_DRAINING: String = "x-talos-route-draining"
const val DEFAULT_OPERATION_DEADLINE_MS: Long = 30_000L

@Serializable
enum class PublicForwarderKind {
    @SerialName("native") NATIVE,
    @SerialName("cloudflare") CLOUDFLARE,
}

@Serializable
enum class RouteKind {
    @SerialName("native") NATIVE,
    @SerialName("direct") DIRECT,
    @SerialName("tunnel") TUNNEL,
}

@Serializable
enum class RouteReadiness {
    @SerialName("wakeable") WAKEABLE,
    @SerialName("starting") STARTING,
    @SerialName("ready") READY,
    @SerialName("draining") DRAINING,
    @SerialName("unavailable") UNAVAILABLE;

    val exposesDescriptor: Boolean get() = this == READY
}

@Serializable
enum class RouteOperation {
    @SerialName("computerRequest") COMPUTER_REQUEST,
    @SerialName("sessionDetailRead") SESSION_DETAIL_READ,
    @SerialName("sessionActiveTurnRead") SESSION_ACTIVE_TURN_READ,
    @SerialName("sessionQueueRead") SESSION_QUEUE_READ,
    @SerialName("sessionHistoryRead") SESSION_HISTORY_READ,
    @SerialName("sessionEventsSubscribe") SESSION_EVENTS_SUBSCRIBE,
    @SerialName("sessionTimelineRecoveryRead") SESSION_TIMELINE_RECOVERY_READ,
}

enum class RouteFailureClass {
    REACHABILITY,
    PLATFORM_RESTRICTION,
    TRUST_FAILURE,
    AUTHORIZATION_FAILURE,
    POLICY_OR_CONTRACT_FAILURE,
}

enum class RouteFailureKind(val failureClass: RouteFailureClass) {
    DIRECT_UNSUPPORTED(RouteFailureClass.REACHABILITY),
    NO_LOCAL_ROUTE(RouteFailureClass.REACHABILITY),
    CONNECTION_REFUSED(RouteFailureClass.REACHABILITY),
    REACHABILITY_TIMEOUT(RouteFailureClass.REACHABILITY),
    TRANSPORT_LOST_BEFORE_DISPATCH(RouteFailureClass.REACHABILITY),
    OS_LOCAL_NETWORK_PERMISSION_DENIED(RouteFailureClass.PLATFORM_RESTRICTION),
    PLATFORM_VERIFICATION_UNAVAILABLE(RouteFailureClass.PLATFORM_RESTRICTION),
    TLS_VERIFICATION_FAILED(RouteFailureClass.TRUST_FAILURE),
    HOST_PROOF_INVALID(RouteFailureClass.TRUST_FAILURE),
    ORIGIN_OR_PEER_MISMATCH(RouteFailureClass.TRUST_FAILURE),
    REDIRECT_REJECTED(RouteFailureClass.TRUST_FAILURE),
    UNAUTHENTICATED(RouteFailureClass.AUTHORIZATION_FAILURE),
    ACCESS_DENIED(RouteFailureClass.AUTHORIZATION_FAILURE),
    ACCESS_REVOKED(RouteFailureClass.AUTHORIZATION_FAILURE),
    GRANT_INVALID_OR_CONSUMED(RouteFailureClass.AUTHORIZATION_FAILURE),
    STALE_AUTHORITY_EPOCH(RouteFailureClass.AUTHORIZATION_FAILURE),
    LEASE_UNAVAILABLE_OR_EXPIRED(RouteFailureClass.AUTHORIZATION_FAILURE),
    FRESHNESS_EXPIRED(RouteFailureClass.AUTHORIZATION_FAILURE),
    OPERATION_NOT_ALLOWED(RouteFailureClass.POLICY_OR_CONTRACT_FAILURE),
    CONFLICTING_ROUTE_MODE(RouteFailureClass.POLICY_OR_CONTRACT_FAILURE),
    MALFORMED_DISCOVERY(RouteFailureClass.POLICY_OR_CONTRACT_FAILURE),
    INCOMPATIBLE_PROTOCOL_VERSION(RouteFailureClass.POLICY_OR_CONTRACT_FAILURE),
    UPGRADE_REQUIRED(RouteFailureClass.POLICY_OR_CONTRACT_FAILURE),
    AMBIGUOUS_PLATFORM_ERROR(RouteFailureClass.POLICY_OR_CONTRACT_FAILURE);

    val permitsPublicFallback: Boolean
        get() = failureClass == RouteFailureClass.REACHABILITY ||
            failureClass == RouteFailureClass.PLATFORM_RESTRICTION

    val permitsReachabilitySuppression: Boolean
        get() = this == NO_LOCAL_ROUTE || this == CONNECTION_REFUSED || this == REACHABILITY_TIMEOUT

    internal val permitsVerifiedPreDispatchFallback: Boolean
        get() = this == NO_LOCAL_ROUTE ||
            this == CONNECTION_REFUSED ||
            this == REACHABILITY_TIMEOUT ||
            this == TRANSPORT_LOST_BEFORE_DISPATCH
}

internal fun RouteFailureKind.toTalosReason(routeKind: RouteKind? = null): TalosException.Reason = when (this) {
    RouteFailureKind.UNAUTHENTICATED ->
        if (routeKind == RouteKind.DIRECT || routeKind == RouteKind.TUNNEL) {
            TalosException.Reason.UNAVAILABLE
        } else {
            TalosException.Reason.UNAUTHORIZED
        }
    RouteFailureKind.ACCESS_DENIED,
    RouteFailureKind.ACCESS_REVOKED,
    RouteFailureKind.OPERATION_NOT_ALLOWED,
    RouteFailureKind.UPGRADE_REQUIRED -> TalosException.Reason.FORBIDDEN
    RouteFailureKind.NO_LOCAL_ROUTE,
    RouteFailureKind.CONNECTION_REFUSED,
    RouteFailureKind.REACHABILITY_TIMEOUT,
    RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH -> TalosException.Reason.NETWORK
    RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED,
    RouteFailureKind.DIRECT_UNSUPPORTED,
    RouteFailureKind.OS_LOCAL_NETWORK_PERMISSION_DENIED,
    RouteFailureKind.PLATFORM_VERIFICATION_UNAVAILABLE -> TalosException.Reason.UNAVAILABLE
    else -> TalosException.Reason.INVALID_RESPONSE
}

class TalosRouteException(
    val failureKind: RouteFailureKind,
    val routeKind: RouteKind? = null,
    code: String? = null,
    val routeDraining: Boolean = false,
    val retryAfterMs: Long? = null,
    reason: TalosException.Reason = failureKind.toTalosReason(routeKind),
) : TalosException(
    reason = reason,
    code = code ?: failureKind.name,
    message = failureKind.name,
) {
    val failureClass: RouteFailureClass get() = failureKind.failureClass
    val errorCode: String = code ?: failureKind.name

    fun toTalosException(): TalosException = TalosException(reason = reason, code = errorCode)
}

@Serializable
data class ComputerRouteCapabilities(
    val versions: List<Int>,
    val lanDirectVersions: List<Int> = emptyList(),
    val nativeControlVersions: List<Int> = emptyList(),
) {
    fun validate(relay: Boolean): PublicForwarderKind {
        validateVersionList(versions, allowEmpty = false)
        validateVersionList(lanDirectVersions, allowEmpty = true)
        validateVersionList(nativeControlVersions, allowEmpty = true)
        if (!relay && nativeControlVersions.isNotEmpty()) {
            throw TalosRouteException(RouteFailureKind.CONFLICTING_ROUTE_MODE)
        }
        return if (relay) PublicForwarderKind.NATIVE else PublicForwarderKind.CLOUDFLARE
    }
}

sealed interface NegotiatedRouteMode {
    data class RouteAware(
        val protocolVersion: Int,
        val publicForwarder: PublicForwarderKind,
        val lanDirectVersion: Int? = null,
        val nativeControlVersion: Int? = null,
    ) : NegotiatedRouteMode

    data object LegacyNative : NegotiatedRouteMode
    data object Standalone : NegotiatedRouteMode
}

data class ClientNegotiationPolicy(
    val supportedVersions: List<Int> = listOf(COMPUTER_ROUTES_PROTOCOL_V1),
    val supportedLanDirectVersions: List<Int> = emptyList(),
    val supportedNativeControlVersions: List<Int> = emptyList(),
    val allowLegacyNative: Boolean = true,
    val allowStandalone: Boolean = false,
)

fun negotiateComputerRoutes(
    relay: Boolean,
    advertised: ComputerRouteCapabilities?,
    policy: ClientNegotiationPolicy,
): NegotiatedRouteMode {
    if (advertised != null) {
        val publicForwarder = advertised.validate(relay)
        val protocolVersion = highestCommonVersion(advertised.versions, policy.supportedVersions)
            ?: throw TalosRouteException(RouteFailureKind.INCOMPATIBLE_PROTOCOL_VERSION)
        val lanDirectVersion = highestCommonVersion(
            advertised.lanDirectVersions,
            policy.supportedLanDirectVersions,
        )
        val nativeControlVersion = if (publicForwarder == PublicForwarderKind.NATIVE) {
            highestCommonVersion(
                advertised.nativeControlVersions,
                policy.supportedNativeControlVersions,
            )
        } else {
            null
        }
        return NegotiatedRouteMode.RouteAware(
            protocolVersion = protocolVersion,
            publicForwarder = publicForwarder,
            lanDirectVersion = lanDirectVersion,
            nativeControlVersion = nativeControlVersion,
        )
    }
    if (relay) {
        if (policy.allowLegacyNative) return NegotiatedRouteMode.LegacyNative
        throw TalosRouteException(RouteFailureKind.UPGRADE_REQUIRED)
    }
    if (policy.allowStandalone) return NegotiatedRouteMode.Standalone
    throw TalosRouteException(RouteFailureKind.UPGRADE_REQUIRED)
}

private fun validateVersionList(versions: List<Int>, allowEmpty: Boolean) {
    if (!allowEmpty && versions.isEmpty()) {
        throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY)
    }
    val seen = HashSet<Int>(versions.size)
    for (version in versions) {
        if (version <= 0 || !seen.add(version)) {
            throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY)
        }
    }
}

private fun highestCommonVersion(advertised: List<Int>, supported: List<Int>): Int? =
    advertised.filter { it in supported }.maxOrNull()

@Serializable
internal data class RouteEndpointDescriptor(
    val routeId: String,
    val kind: RouteKind,
    val revision: Long,
    val hostIncarnation: String,
    val capabilities: List<RouteOperation>,
    val expiresAt: Long,
    val origin: String? = null,
    val hostKeyRef: String? = null,
) {
    fun validate(allowLoopbackForTesting: Boolean = false) {
        if (routeId.isBlank() || hostIncarnation.isBlank() || revision <= 0 || expiresAt <= 0) {
            throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, kind)
        }
        if (capabilities.isEmpty() || capabilities.distinct().size != capabilities.size) {
            throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, kind)
        }
        when (kind) {
            RouteKind.NATIVE -> {
                if (origin != null || hostKeyRef != null) {
                    throw TalosRouteException(RouteFailureKind.CONFLICTING_ROUTE_MODE, kind)
                }
            }
            RouteKind.DIRECT, RouteKind.TUNNEL -> {
                val targetOrigin = origin ?: throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, kind)
                validateRouteOrigin(targetOrigin, kind, allowLoopbackForTesting)
                if (hostKeyRef.isNullOrBlank()) {
                    throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, kind)
                }
            }
        }
    }
}

@Serializable
internal data class PublicRouteState(
    val provider: PublicForwarderKind,
    val readiness: RouteReadiness,
    val descriptor: RouteEndpointDescriptor? = null,
) {
    fun validate(allowLoopbackForTesting: Boolean = false) {
        if (descriptor != null && !readiness.exposesDescriptor) {
            throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY)
        }
        if (descriptor != null) {
            descriptor.validate(allowLoopbackForTesting)
            val validPair = (provider == PublicForwarderKind.NATIVE && descriptor.kind == RouteKind.NATIVE) ||
                (provider == PublicForwarderKind.CLOUDFLARE && descriptor.kind == RouteKind.TUNNEL)
            if (!validPair) {
                throw TalosRouteException(RouteFailureKind.CONFLICTING_ROUTE_MODE, descriptor.kind)
            }
        }
    }
}

@Serializable
internal data class ResolveComputerRouteRequest(
    val targetSessionId: String,
    val operations: List<RouteOperation>,
    val lanDirectVersion: Int? = null,
    val deviceKeyId: String,
)

@Serializable
internal data class ResolveComputerRouteResponse(
    val computerId: String,
    val authorityEpoch: String,
    val deploymentRevision: Long,
    val publicForwarder: PublicRouteState,
    val direct: RouteEndpointDescriptor? = null,
    val resolvedAt: Long,
    val expiresAt: Long,
    val hostVerificationKey: String? = null,
) {
    fun validate(expectedComputerId: String, allowLoopbackForTesting: Boolean = false) {
        if (computerId != expectedComputerId || authorityEpoch.isBlank() || deploymentRevision <= 0) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH)
        }
        publicForwarder.validate(allowLoopbackForTesting)
        if (direct != null) {
            if (direct.kind != RouteKind.DIRECT) {
                throw TalosRouteException(RouteFailureKind.CONFLICTING_ROUTE_MODE, direct.kind)
            }
            direct.validate(allowLoopbackForTesting)
        }
        if (resolvedAt <= 0 || expiresAt <= resolvedAt || expiresAt - resolvedAt > MAX_ROUTE_DESCRIPTOR_CACHE_SECS) {
            throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY)
        }
    }
}

@Serializable
internal data class AcquireRouteDemandRequest(
    val clientRequestId: String,
    val deviceKeyId: String,
    val targetSessionId: String,
    val operations: List<RouteOperation>,
)

@Serializable
internal data class AcquireRouteDemandResponse(
    val demandId: String,
    val computerId: String,
    val readiness: RouteReadiness,
    val expiresAt: Long,
    val retryAfterMs: Long,
)

@Serializable
internal data class ReleaseRouteDemandResponse(
    val demandId: String,
    val released: Boolean,
)

@Serializable
internal data class IssueRouteGrantRequest(
    val routeId: String,
    val kind: RouteKind,
    val origin: String,
    val hostIncarnation: String,
    val authorityEpoch: String,
    val bindingRevision: Long,
    val deploymentRevision: Long,
    val deviceKeyId: String,
    val targetSessionId: String,
    val operations: List<RouteOperation>,
)

@Serializable
internal data class IssueRouteGrantResponse(
    val grantToken: String,
    val grantId: String,
    val authorityEpoch: String,
    val routeId: String,
    val routeKind: RouteKind,
    val issuedAt: Long,
    val expiresAt: Long,
) {
    override fun toString(): String =
        "IssueRouteGrantResponse(grantToken=[REDACTED], grantId=$grantId, routeId=$routeId, routeKind=$routeKind)"
}

@Serializable
internal data class RouteSessionChallengeRequest(
    val clientNonce: String,
    val intendedOrigin: String,
    val computerId: String,
    val hostIncarnation: String,
    val routeId: String,
    val bindingRevision: Long,
)

@Serializable
data class RouteSessionChallengeResponse(
    val challengeId: String,
    val clientNonce: String,
    val computerId: String,
    val hostIncarnation: String,
    val routeId: String,
    val bindingRevision: Long,
    val hostKeyRef: String,
    val hostProof: String,
    val expiresAt: Long,
)

@Serializable
internal data class CreateRouteSessionRequest(
    val challengeId: String,
    val grantToken: String,
    val deviceKeyId: String,
    val deviceProof: String,
) {
    override fun toString(): String =
        "CreateRouteSessionRequest(challengeId=$challengeId, grantToken=[REDACTED], deviceKeyId=$deviceKeyId, deviceProof=[REDACTED])"
}

@Serializable
internal data class CreateRouteSessionResponse(
    val routeSessionId: String,
    val sessionToken: String,
    val decisionId: String,
    val routeId: String,
    val routeKind: RouteKind,
    val allowedOperations: List<RouteOperation>,
    val expiresAt: Long,
) {
    override fun toString(): String =
        "CreateRouteSessionResponse(routeSessionId=$routeSessionId, sessionToken=[REDACTED], decisionId=$decisionId, routeId=$routeId, routeKind=$routeKind)"
}

/**
 * Validates an approved bare `https://` origin for Direct or Tunnel routes,
 * mirroring `talos-rs/crates/common/types/src/computer_routes/origin.rs`.
 */
fun validateHttpsOrigin(origin: String, kind: RouteKind) {
    validateRouteOrigin(origin, kind, allowLoopbackForTesting = false)
}

internal fun validateRouteOrigin(origin: String, kind: RouteKind, allowLoopbackForTesting: Boolean) {
    if (allowLoopbackForTesting && (origin.startsWith("http://127.0.0.1:") || origin.startsWith("https://127.0.0.1:"))) {
        val parsed = origin.toHttpUrlOrNull()
            ?: throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        if (parsed.encodedPath != "/" || parsed.encodedQuery != null || parsed.fragment != null ||
            parsed.username.isNotEmpty() || parsed.password.isNotEmpty() || origin.endsWith("/")
        ) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        }
        return
    }
    if (origin.any { it.code > 127 || it.code < 33 } ||
        !origin.startsWith("https://") ||
        origin.endsWith('/') ||
        origin.endsWith(':') ||
        '\\' in origin ||
        '%' in origin ||
        '@' in origin ||
        '?' in origin ||
        '#' in origin
    ) {
        throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
    }

    val rawAuthority = origin.removePrefix("https://")
    val (rawHost, rawPort) = splitAuthority(rawAuthority)
    if (rawPort != null) {
        val port = rawPort.toIntOrNull()
        if (port == null || port !in 1..65535 || rawPort != port.toString()) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        }
    }

    val parsed = origin.toHttpUrlOrNull()
        ?: throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
    if (!parsed.isHttps || parsed.username.isNotEmpty() || parsed.password.isNotEmpty() ||
        parsed.encodedPath != "/" || parsed.encodedQuery != null || parsed.fragment != null
    ) {
        throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
    }

    val isBracketedIpv6 = rawAuthority.startsWith("[")
    if (isBracketedIpv6) {
        if (kind != RouteKind.DIRECT) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        }
        val addr = parseLiteralIp(rawHost) as? Inet6Address
            ?: throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        if (!isApprovedPrivateIpv6(addr)) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        }
        return
    }

    if (looksLikeIpv4OrNumeric(rawHost)) {
        if (kind != RouteKind.DIRECT) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        }
        val addr = parseStrictIpv4(rawHost)
            ?: throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        if (!isApprovedPrivateIpv4(addr)) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        }
        return
    }

    validateDnsHostname(rawHost, kind)
}

private fun splitAuthority(authority: String): Pair<String, String?> {
    if (authority.startsWith("[")) {
        val close = authority.indexOf(']')
        if (close <= 1) throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH)
        val host = authority.substring(1, close)
        val rest = authority.substring(close + 1)
        val port = when {
            rest.isEmpty() -> null
            rest.startsWith(":") -> rest.substring(1)
            else -> throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH)
        }
        return host to port
    }
    val colon = authority.indexOf(':')
    return if (colon < 0) {
        authority to null
    } else {
        authority.substring(0, colon) to authority.substring(colon + 1)
    }
}

private fun looksLikeIpv4OrNumeric(host: String): Boolean {
    if (host.isEmpty()) return false
    if (host.all { it.isDigit() || it == '.' }) return true
    if (host.startsWith("0x", ignoreCase = true) || host.split('.').lastOrNull()?.all { it.isDigit() } == true) {
        return true
    }
    return false
}

private fun parseStrictIpv4(host: String): Inet4Address? {
    val parts = host.split('.')
    if (parts.size != 4) return null
    val bytes = ByteArray(4)
    for (i in 0 until 4) {
        val part = parts[i]
        if (part.isEmpty() || (part.length > 1 && part.startsWith('0'))) return null
        val value = part.toIntOrNull() ?: return null
        if (value !in 0..255) return null
        bytes[i] = value.toByte()
    }
    return InetAddress.getByAddress(bytes) as? Inet4Address
}

private fun parseLiteralIp(host: String): InetAddress? =
    if (':' in host) runCatching { InetAddress.getByName(host) }.getOrNull() else null

internal fun isApprovedPrivateIp(addr: InetAddress): Boolean = when (addr) {
    is Inet4Address -> isApprovedPrivateIpv4(addr)
    is Inet6Address -> isApprovedPrivateIpv6(addr)
    else -> false
}

private fun isApprovedPrivateIpv4(addr: Inet4Address): Boolean {
    val b = addr.address
    val b0 = b[0].toInt() and 0xff
    val b1 = b[1].toInt() and 0xff
    val isPrivate = b0 == 10 || (b0 == 172 && b1 in 16..31) || (b0 == 192 && b1 == 168)
    return isPrivate && !addr.isLoopbackAddress && !addr.isLinkLocalAddress &&
        !addr.isAnyLocalAddress && !addr.isMulticastAddress
}

private fun isApprovedPrivateIpv6(addr: Inet6Address): Boolean {
    val b = addr.address
    val firstWord = ((b[0].toInt() and 0xff) shl 8) or (b[1].toInt() and 0xff)
    val isUniqueLocal = (firstWord and 0xfe00) == 0xfc00
    val isLinkLocal = (firstWord and 0xffc0) == 0xfe80
    val isIpv4Mapped = (0 until 10).all { b[it] == 0.toByte() } &&
        b[10] == 0xff.toByte() && b[11] == 0xff.toByte()
    return isUniqueLocal && !isLinkLocal && !isIpv4Mapped &&
        !addr.isLoopbackAddress && !addr.isAnyLocalAddress && !addr.isMulticastAddress
}

private fun validateDnsHostname(host: String, kind: RouteKind) {
    if (host.length > 253 || '.' !in host || host == "localhost" ||
        host.endsWith(".localhost") || host == "metadata.google.internal"
    ) {
        throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
    }
    for (label in host.split('.')) {
        if (label.isEmpty() || label.length > 63 || label.startsWith('-') || label.endsWith('-') ||
            !label.all { it in 'a'..'z' || it in '0'..'9' || it == '-' }
        ) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
        }
    }
}

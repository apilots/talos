package love.talos.sdk

import okhttp3.ConnectionPool
import okhttp3.CookieJar
import okhttp3.Dns
import okhttp3.Interceptor
import okhttp3.OkHttpClient
import java.io.IOException
import java.net.InetAddress
import java.net.Proxy
import java.security.SecureRandom
import java.util.concurrent.TimeUnit

interface RouteClock {
    fun monotonicMs(): Long
    fun nowEpochSecs(): Long

    companion object {
        val SYSTEM: RouteClock = object : RouteClock {
            override fun monotonicMs(): Long = System.nanoTime() / 1_000_000L
            override fun nowEpochSecs(): Long = System.currentTimeMillis() / 1000L
        }
    }
}

enum class LanAccessDecision {
    ALLOWED,
    OS_PERMISSION_DENIED,
    PLATFORM_VERIFICATION_UNAVAILABLE,
    NO_LOCAL_ROUTE,
}

fun interface LanAccessChecker {
    suspend fun check(origin: String, computerId: String): LanAccessDecision
}

fun interface HostProofVerifier {
    suspend fun verify(
        challenge: RouteSessionChallengeResponse,
        expectedOrigin: String,
        expectedHostKeyRef: String,
        expectedRouteKind: RouteKind,
    ): Boolean
}

data class SessionCreateProofContext(
    val challengeId: String,
    val clientNonce: String,
    val computerId: String,
    val hostIncarnation: String,
    val routeId: String,
    val routeKind: RouteKind,
    val origin: String,
    val bindingRevision: Long,
    val deviceKeyId: String,
    val grantToken: String,
    val targetSessionId: String,
    val requestedOperations: List<RouteOperation>,
) {
    override fun toString(): String =
        "SessionCreateProofContext(challengeId=$challengeId, computerId=$computerId, routeId=$routeId, " +
            "routeKind=$routeKind, bindingRevision=$bindingRevision, deviceKeyId=$deviceKeyId, " +
            "grantToken=[REDACTED], targetSessionId=$targetSessionId, requestedOperations=$requestedOperations)"
}

fun interface DeviceProofSigner {
    suspend fun sign(context: SessionCreateProofContext): String
}

data class RequestProofContext(
    val routeSessionId: String,
    val deviceKeyId: String,
    val computerId: String,
    val routeId: String,
    val routeKind: RouteKind,
    val origin: String,
    val requestPath: String,
    val operation: RouteOperation,
    val targetSessionId: String,
)

fun interface RequestDeviceProofSigner {
    suspend fun signRequest(context: RequestProofContext): String
}

/**
 * Opt-in configuration for feat-075 negotiated Computer route selection.
 * All platform secrets, signing, Host proof verification, and OS LAN permission
 * checks are injected; no credentials or provider keys are embedded in the SDK.
 */
data class ComputerRoutesConfig(
    val deviceKeyId: String,
    val hostProofVerifier: HostProofVerifier,
    val deviceProofSigner: DeviceProofSigner,
    val requestDeviceProofSigner: RequestDeviceProofSigner,
    val lanDirectEnabled: Boolean = false,
    val lanAccessChecker: LanAccessChecker = LanAccessChecker { _, _ ->
        LanAccessDecision.PLATFORM_VERIFICATION_UNAVAILABLE
    },
    val allowLegacyNative: Boolean = true,
    val coldProbeBudgetMs: Long = 150L,
    val reachabilitySuppressionMs: Long = 30_000L,
    val descriptorCacheMaxSecs: Long = MAX_ROUTE_DESCRIPTOR_CACHE_SECS,
    val operationDeadlineMs: Long = DEFAULT_OPERATION_DEADLINE_MS,
    val clock: RouteClock = RouteClock.SYSTEM,
    val nonceGenerator: () -> String = ::defaultNonce,
    internal val alternateClientFactory: ((origin: String, kind: RouteKind) -> OkHttpClient)? = null,
    internal val allowLoopbackOriginForTesting: Boolean = false,
    val nativeDeviceSigner: NativeDeviceSigner? = null,
    val trustedOrigin: ((computerId: String, origin: String, hostKeyRef: String, kind: RouteKind) -> Boolean)? = null,
) {
    init {
        require(deviceKeyId.isNotBlank()) { "deviceKeyId must not be blank" }
        require(coldProbeBudgetMs > 0) { "coldProbeBudgetMs must be positive" }
        require(reachabilitySuppressionMs > 0) { "reachabilitySuppressionMs must be positive" }
        require(descriptorCacheMaxSecs in 1..MAX_ROUTE_DESCRIPTOR_CACHE_SECS) {
            "descriptorCacheMaxSecs must be in 1..$MAX_ROUTE_DESCRIPTOR_CACHE_SECS"
        }
        require(operationDeadlineMs > 0) { "operationDeadlineMs must be positive" }
    }

    internal fun buildAlternateClient(origin: String, kind: RouteKind): OkHttpClient =
        alternateClientFactory?.invoke(origin, kind)
            ?: defaultAlternateHttpClient(kind, allowLoopbackOriginForTesting)

    internal fun negotiationPolicy(): ClientNegotiationPolicy = ClientNegotiationPolicy(
        supportedVersions = listOf(COMPUTER_ROUTES_PROTOCOL_V1),
        supportedLanDirectVersions = if (lanDirectEnabled) listOf(LAN_DIRECT_PROTOCOL_V1) else emptyList(),
        supportedNativeControlVersions = emptyList(),
        allowLegacyNative = allowLegacyNative,
        allowStandalone = false,
    )
}

internal class UntrustedDirectPeerException(message: String) : IOException(message)

internal class DirectPrivateUnicastDns(
    private val delegate: Dns = Dns.SYSTEM,
    private val allowLoopbackForTesting: Boolean = false,
) : Dns {
    override fun lookup(hostname: String): List<InetAddress> {
        val addresses = delegate.lookup(hostname)
        if (addresses.isEmpty()) {
            throw UntrustedDirectPeerException("Direct hostname resolved to no addresses.")
        }
        for (addr in addresses) {
            if (!isPermittedDirectAddress(addr, allowLoopbackForTesting)) {
                throw UntrustedDirectPeerException("Direct hostname resolved to an unapproved peer IP.")
            }
        }
        return addresses
    }
}

internal fun isPermittedDirectAddress(addr: InetAddress, allowLoopbackForTesting: Boolean): Boolean =
    isApprovedPrivateIp(addr) || (allowLoopbackForTesting && addr.isLoopbackAddress)

private val secureRandom = SecureRandom()

private fun defaultNonce(): String {
    val bytes = ByteArray(16)
    secureRandom.nextBytes(bytes)
    return bytes.joinToString("") { "%02x".format(it) }
}

internal fun defaultAlternateHttpClient(
    kind: RouteKind = RouteKind.TUNNEL,
    allowLoopbackForTesting: Boolean = false,
): OkHttpClient {
    val builder = OkHttpClient.Builder()
        .followRedirects(false)
        .followSslRedirects(false)
        .retryOnConnectionFailure(false)
        .cookieJar(CookieJar.NO_COOKIES)
        .readTimeout(60, TimeUnit.SECONDS)
    if (kind == RouteKind.DIRECT) {
        builder
            .proxy(Proxy.NO_PROXY)
            .connectionPool(ConnectionPool(0, 1, TimeUnit.MILLISECONDS))
            .dns(DirectPrivateUnicastDns(allowLoopbackForTesting = allowLoopbackForTesting))
            .addNetworkInterceptor(Interceptor { chain ->
                val peer = chain.connection()?.socket()?.inetAddress
                if (peer == null || !isPermittedDirectAddress(peer, allowLoopbackForTesting)) {
                    throw UntrustedDirectPeerException("Direct connected peer IP is not approved private unicast.")
                }
                chain.proceed(chain.request())
            })
    }
    return builder.build()
}

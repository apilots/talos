package love.talos.sdk

import love.talos.sdk.generated.CloudLoginStartRequest
import love.talos.sdk.generated.GatewayPaths
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap

internal inline fun <reified T> JsonObject.read(): T = try {
    wire.decodeFromJsonElement<T>(this)
} catch (_: SerializationException) {
    fail()
}

private fun String.cloudUrl(): String {
    val url = toHttpUrlOrNull() ?: fail()
    if (!url.isHttps || url.host != "cloud.talos.love" || url.port != 443 ||
        url.username.isNotEmpty() || url.password.isNotEmpty()
    ) fail()
    return url.toString()
}

private fun JsonObject.milliseconds(key: String): Long =
    (get(key) as? JsonPrimitive)?.takeUnless { it.isString }?.longOrNull?.takeIf { it > 0 } ?: fail()

private fun JsonObject.interval() = milliseconds("interval_ms").takeIf { it <= 86_400_000L } ?: fail()

@Serializable
private class User(val user_id: String, val username: String, val disabled: Boolean) {
    fun credential(token: String): Credential {
        if (disabled) fail(FORBIDDEN)
        if (user_id.isBlank() || !token.headerSafe()) fail()
        return Credential(user_id, username, token)
    }
}

internal suspend fun Transport.verifyAccount(credential: Credential): Credential = try {
    val user = api.userCurrent().obj("user").read<User>()
    if (user.user_id != credential.userId) fail(UNAUTHORIZED)
    user.credential(credential.token)
} catch (e: TalosException) {
    if (e.reason == UNAUTHORIZED) invalidateOwnerAccount(credential)
    throw e
}

@Serializable
private class Node(
    val nodeId: String,
    val displayName: String,
    val ownerUserId: String? = null,
    val available: Boolean,
)

@Serializable
private class DeviceDirectory(val devices: List<ConnectionDevice>)

@Serializable
private class Directory(val data: List<Node>, val nextCursor: String? = null)

internal fun mcpCallbackQuery(state: String, code: String?, error: String?, issuer: String?): Map<String, String?> {
    if (state.isBlank() || (code == null) == (error == null)) fail(INVALID_REQUEST)
    return mapOf("state" to state, "code" to code, "error" to error, "iss" to issuer)
}

internal class Connections(
    private val origin: HttpUrl = "https://connections.talos.love".toHttpUrl(),
    private val routesConfig: ComputerRoutesConfig? = null,
    private val deviceKeys: DeviceKeyStore? = null,
    private val lanAccess: LanAccessChecker? = null,
) : TalosClient {
    private val root = Transport(origin, owner = this)
    private val policy = routesConfig?.negotiationPolicy() ?: deviceKeys?.let {
        ClientNegotiationPolicy(supportedLanDirectVersions = if (lanAccess != null) listOf(LAN_DIRECT_PROTOCOL_V1) else emptyList())
    }
    private val managers = ConcurrentHashMap<String, ComputerConnectionManager>()
    private val retired = mutableSetOf<String>()
    @Volatile
    private var pinnedMode: NegotiatedRouteMode? = null

    internal suspend fun negotiatedMode(): NegotiatedRouteMode {
        pinnedMode?.let { return it }
        val config = policy ?: ClientNegotiationPolicy(allowStandalone = origin.isLoopbackOrigin())
        val caps = capabilities()
        return negotiateAndPin(caps, config)
    }

    @Synchronized
    private fun negotiateAndPin(caps: JsonObject, config: ClientNegotiationPolicy): NegotiatedRouteMode {
        val relayElem = caps["relay"] as? JsonPrimitive
        val relay = relayElem?.takeUnless { it.isString }?.booleanOrNull
            ?: throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY)
        val advertised = caps["computerRoutes"]?.let { elem ->
            if (elem is JsonNull) null
            else if (elem is JsonObject) {
                try {
                    Json.decodeFromJsonElement<ComputerRouteCapabilities>(elem)
                } catch (_: SerializationException) {
                    throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY)
                }
            } else {
                throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY)
            }
        }
        val mode = negotiateComputerRoutes(relay, advertised, config)
        val existing = pinnedMode
        if (existing != null && existing != mode) {
            throw TalosRouteException(RouteFailureKind.CONFLICTING_ROUTE_MODE)
        }
        pinnedMode = mode
        return mode
    }

    override suspend fun health() = root.get(GatewayPaths.DISCOVERY_HEALTH)
    override suspend fun capabilities() = root.get(GatewayPaths.DISCOVERY_CAPABILITIES)
    override suspend fun mcpOauthCallback(state: String, code: String?, error: String?, issuer: String?): String {
        return root.text(GatewayPaths.AUTH_MCP_OAUTH_CALLBACK, mcpCallbackQuery(state, code, error, issuer))
    }

    override suspend fun checkService() {
        // A resumed client can still have idle sockets on the previous network.
        // Recheck over a fresh connection without interrupting active requests or replaying writes.
        root.discardIdleConnections()
        val health = health()
        if (health.string("service") != "talos-connections" || health.string("status") != "healthy" ||
            health["auth_enabled"] != JsonPrimitive(true)
        ) fail(UNAVAILABLE)
        health.required("cloud_auth_url").cloudUrl()
        val caps = capabilities()
        negotiateAndPin(caps, policy ?: ClientNegotiationPolicy(allowStandalone = false))
    }

    override suspend fun startLogin(request: CloudLoginStartRequest): LoginAttempt {
        val result = root.api.authLoginStart(wire.encodeToJsonElement(request).jsonObject)
        return LoginAttempt(
            result.required("login_id"),
            result.required("login_url").cloudUrl(),
            result.required("user_code"),
            result.milliseconds("expires_at_ms"),
            result.interval(),
        )
    }

    override suspend fun pollLogin(loginId: String): LoginResult {
        val result = root.api.authLoginStatus(queryParams("login_id" to loginId))
        return when (result.required("status")) {
            "pending" -> LoginResult.Pending(result.interval())
            "authenticated" -> {
                if (!result.required("token_type").equals("bearer", ignoreCase = true)) fail()
                LoginResult.Authenticated(result.obj("user").read<User>().credential(result.required("access_token")))
            }
            "denied" -> LoginResult.Denied
            "expired" -> LoginResult.Expired
            else -> fail()
        }
    }

    override suspend fun cancelLogin(loginId: String) {
        val result = root.api.authLoginCancel(buildJsonObject { put("login_id", loginId) })
        if (result["success"] != JsonPrimitive(true)) fail()
    }

    override suspend fun verify(credential: Credential): Credential = try {
        root.scoped(credential).verifyAccount(credential)
    } catch (e: TalosException) {
        if (policy != null && e.reason == UNAUTHORIZED) invalidateAccount(credential)
        throw e
    }

    override suspend fun computers(credential: Credential): List<Computer> {
        val account = root.scoped(credential)
        val computers = linkedMapOf<String, Computer>()
        val cursors = mutableSetOf<String>()
        var cursor: String? = null
        do {
            val page = account.api.computerList(queryParams("cursor" to cursor)).read<Directory>()
            for (node in page.data) {
                if (node.ownerUserId != null && node.ownerUserId != credential.userId) fail(FORBIDDEN)
                if (!node.nodeId.headerSafe() || node.nodeId.length > 128) fail()
                computers.getOrPut(node.nodeId) { Computer(node.nodeId, node.displayName, node.available) }
            }
            cursor = page.nextCursor
            if (cursor != null && (cursor.isBlank() || !cursors.add(cursor))) fail()
        } while (cursor != null)
        return computers.values.toList()
    }

    override suspend fun listDevices(credential: Credential): List<ConnectionDevice> =
        root.scoped(credential).get("v1/connections/devices").read<DeviceDirectory>().devices

    override suspend fun revokeDevice(credential: Credential, deviceKeyId: String) {
        root.scoped(credential).revokeDevice(deviceKeyId)
        val prefix = "${credential.userId}\u0000"
        for ((id, manager) in managers) {
            if (id.startsWith(prefix)) manager.revokeDevice(deviceKeyId)
        }
    }

    override suspend fun logout(credential: Credential) {
        if (root.scoped(credential).api.authLogout()["success"] != JsonPrimitive(true)) fail()
    }

    override fun onNetworkChanged() {
        root.discardIdleConnections()
        managers.values.forEach { it.onNetworkChanged() }
    }

    @Synchronized
    internal fun invalidateAccount(credential: Credential) {
        val fp = tokenFingerprint(credential.token)
        val prefix = "${credential.userId}\u0000"
        if (policy != null) retired.add(prefix + fp)
        val keys = managers.keys.filter { it.startsWith(prefix) }
        for (key in keys) {
            managers[key]?.let { if (it.tokenFingerprint == fp && managers.remove(key, it)) it.invalidate() }
        }
        root.cancelSubscriptionsFor(credential)
    }

    @Synchronized
    override fun retainSession(credential: Credential?) {
        val keepUser = credential?.userId
        val keepFp = credential?.let { tokenFingerprint(it.token) }
        val evicted = mutableListOf<ComputerConnectionManager>()
        for ((id, manager) in managers.entries.toList()) {
            val user = id.substringBefore('\u0000')
            if (user != keepUser || manager.tokenFingerprint != keepFp) {
                if (managers.remove(id, manager)) {
                    if (policy != null) retired.add("$user\u0000${manager.tokenFingerprint}")
                    evicted.add(manager)
                }
            }
        }
        evicted.forEach { it.invalidate() }
        root.cancelSubscriptionsExcept(credential)
    }

    @Synchronized
    override fun gateway(credential: Credential, nodeId: String): GatewayClient {
        if (policy == null && !origin.isLoopbackOrigin()) throw TalosRouteException(RouteFailureKind.UNAUTHENTICATED)
        val scoped = root.scoped(credential, nodeId)
        val accountTransport = root.scoped(credential)
        val manager = policy?.let {
            val key = "${credential.userId}\u0000$nodeId"
            val fp = tokenFingerprint(credential.token)
            val prefix = "${credential.userId}\u0000"
            if (prefix + fp in retired) fail(UNAUTHORIZED)
            for ((id, old) in managers) {
                if (id.startsWith(prefix) && old.tokenFingerprint != fp && managers.remove(id, old)) {
                    retired.add(prefix + old.tokenFingerprint)
                    old.invalidate()
                }
            }
            var replaced: ComputerConnectionManager? = null
            val current = managers.compute(key) { _, existing ->
                if (existing != null && !existing.isRevoked && existing.tokenFingerprint == fp) {
                    existing
                } else {
                    replaced = existing
                    ComputerConnectionManager(
                        controlTransport = accountTransport,
                        nativeTransport = scoped,
                        nodeId = nodeId,
                        tokenFingerprint = fp,
                        suppliedConfig = routesConfig,
                        automaticDevice = deviceKeys?.let { storage ->
                            {
                                if (!origin.isHttps) throw TalosRouteException(RouteFailureKind.UNAUTHENTICATED)
                                val alias = deviceAlias(origin.toString(), credential.userId)
                                RouteDevice.automatic(storage.loadOrCreate(alias)).config(lanAccess)
                            }
                        },
                        modeProvider = ::negotiatedMode,
                    )
                }
            }!!
            replaced?.invalidate()
            current
        }
        return ComputerGateway(scoped.routed(manager), credential.userId, nodeId)
    }
}

private fun tokenFingerprint(token: String): String {
    val digest = MessageDigest.getInstance("SHA-256").digest(token.toByteArray(Charsets.UTF_8))
    return digest.joinToString("") { "%02x".format(it) }
}

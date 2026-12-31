package love.talos.sdk

import love.talos.sdk.generated.CloudLoginClientKind
import love.talos.sdk.generated.CloudLoginStartRequest
import love.talos.sdk.generated.GatewayPaths
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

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

internal suspend fun Transport.verifyAccount(credential: Credential): Credential {
    val user = api.userCurrent().obj("user").read<User>()
    if (user.user_id != credential.userId) fail(UNAUTHORIZED)
    return user.credential(credential.token)
}

@Serializable
private class Node(
    val nodeId: String,
    val displayName: String,
    val ownerUserId: String? = null,
    val available: Boolean,
)

@Serializable
private class Directory(val data: List<Node>, val nextCursor: String? = null)

internal fun mcpCallbackQuery(state: String, code: String?, error: String?, issuer: String?): Map<String, String?> {
    if (state.isBlank() || (code == null) == (error == null)) fail(INVALID_REQUEST)
    return mapOf("state" to state, "code" to code, "error" to error, "iss" to issuer)
}

internal class Connections(origin: HttpUrl = "https://connections.talos.love".toHttpUrl()) : TalosClient {
    private val root = Transport(origin)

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
        if (capabilities()["relay"] != JsonPrimitive(true)) fail(UNAVAILABLE)
    }

    override suspend fun startLogin() = startLogin(CloudLoginStartRequest(CloudLoginClientKind.web, "Talos Android"))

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

    override suspend fun verify(credential: Credential) = root.scoped(credential).verifyAccount(credential)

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

    override suspend fun logout(credential: Credential) {
        if (root.scoped(credential).api.authLogout()["success"] != JsonPrimitive(true)) fail()
    }

    override fun gateway(credential: Credential, nodeId: String): GatewayClient =
        ComputerGateway(root.scoped(credential, nodeId), credential.userId, nodeId)
}

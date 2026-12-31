package love.talos.sdk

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
    val user = get("v1/user").obj("user").read<User>()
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

internal class Connections(origin: HttpUrl = "https://connections.talos.love".toHttpUrl()) : TalosClient {
    private val root = Transport(origin)

    override suspend fun checkService() {
        // A resumed client can still have idle sockets on the previous network.
        // Recheck over a fresh connection without interrupting active requests or replaying writes.
        root.discardIdleConnections()
        val health = root.get("health")
        if (health.string("service") != "talos-connections" || health.string("status") != "healthy" ||
            health["auth_enabled"] != JsonPrimitive(true)
        ) fail(UNAVAILABLE)
        health.required("cloud_auth_url").cloudUrl()
        if (root.get("v1/capabilities")["relay"] != JsonPrimitive(true)) fail(UNAVAILABLE)
    }

    override suspend fun startLogin(): LoginAttempt {
        val result = root.post("v1/auth/login/start", buildJsonObject {
            put("client_name", "Talos Android")
            put("client_kind", "web")
        })
        return LoginAttempt(
            result.required("login_id"),
            result.required("login_url").cloudUrl(),
            result.required("user_code"),
            result.milliseconds("expires_at_ms"),
            result.interval(),
        )
    }

    override suspend fun pollLogin(loginId: String): LoginResult {
        val result = root.get("v1/auth/login/status", mapOf("login_id" to loginId))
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
        val result = root.post("v1/auth/login/cancel", buildJsonObject { put("login_id", loginId) })
        if (result["success"] != JsonPrimitive(true)) fail()
    }

    override suspend fun verify(credential: Credential) = root.scoped(credential).verifyAccount(credential)

    override suspend fun computers(credential: Credential): List<Computer> {
        val account = root.scoped(credential)
        val computers = linkedMapOf<String, Computer>()
        val cursors = mutableSetOf<String>()
        var cursor: String? = null
        do {
            val page = account.get("v1/computers", mapOf("cursor" to cursor)).read<Directory>()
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
        if (root.scoped(credential).post("v1/auth/logout")["success"] != JsonPrimitive(true)) fail()
    }

    override fun gateway(credential: Credential, nodeId: String): GatewayClient =
        ComputerGateway(root.scoped(credential, nodeId), credential.userId, nodeId)
}

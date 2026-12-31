package love.talos.sdk

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.flow.retryWhen
import kotlinx.coroutines.flow.single
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.HttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.MultipartBody
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import okio.BufferedSink
import okio.BufferedSource
import java.io.IOException
import java.util.concurrent.TimeUnit

internal fun fail(reason: TalosException.Reason = INVALID_RESPONSE): Nothing = throw TalosException(reason)

internal fun String.headerSafe() = isNotEmpty() && all { it.code in 33..126 }

internal val wire = Json { ignoreUnknownKeys = true }

internal inline fun <reified T> decode(text: String): T = try {
    wire.decodeFromString<T>(text)
} catch (_: SerializationException) {
    fail()
}

internal fun JsonObject.obj(name: String) = this[name] as? JsonObject ?: fail()
internal fun JsonObject.string(name: String) = (this[name] as? JsonPrimitive)?.takeIf { it.isString }?.content
internal fun JsonObject.required(name: String) = string(name)?.takeIf { it.isNotBlank() } ?: fail()

internal data class Frame(val event: String, val data: String)

// Even a 503 with Retry-After: 0 must not automatically replay a mutation.
private class Mutation(private val body: RequestBody) : RequestBody() {
    override fun contentType() = body.contentType()
    override fun contentLength() = body.contentLength()
    override fun isOneShot() = true
    override fun writeTo(sink: BufferedSink) = body.writeTo(sink)
}

internal class Transport(
    private val origin: HttpUrl,
    private val client: OkHttpClient = OkHttpClient.Builder()
        .followRedirects(false)
        .followSslRedirects(false)
        .retryOnConnectionFailure(false)
        .readTimeout(60, TimeUnit.SECONDS)
        .build(),
    private val credential: Credential? = null,
    val nodeId: String? = null,
) {
    val userId get() = credential?.userId ?: fail(INVALID_REQUEST)
    fun discardIdleConnections() = client.connectionPool.evictAll()
    fun account() = scoped(credential ?: fail(INVALID_REQUEST))
    val host get() = origin.host
    suspend fun availableComputers() = Connections(origin).computers(credential ?: fail(INVALID_REQUEST))
    suspend fun checkConnections() = Connections(origin).checkService()
    fun forComputer(id: String) = scoped(credential ?: fail(INVALID_REQUEST), id)

    suspend fun put(path: String, query: Map<String, String?>, body: JsonObject): JsonObject =
        unwrap(request(path, query, method = "PUT", body = body).single().data)

    fun scoped(account: Credential, computer: String? = null): Transport {
        if (account.userId.isBlank() || !account.token.headerSafe()) fail(INVALID_REQUEST)
        if (computer != null && (!computer.headerSafe() || computer.length > 128)) fail(INVALID_REQUEST)
        return Transport(origin, client, account, computer)
    }

    fun segment(value: String): String =
        origin.newBuilder().addPathSegment(value).build().encodedPathSegments.last()

    suspend fun get(path: String, query: Map<String, String?> = emptyMap()): JsonObject =
        request(path, query).single().let { unwrap(it.data, path == "health") }

    suspend fun post(path: String, body: JsonObject? = null, key: String? = null): JsonObject =
        unwrap(request(path, method = "POST", body = body, key = key).single().data)

    suspend fun delete(path: String, body: JsonObject? = null): JsonObject =
        unwrap(request(path, method = "DELETE", body = body).single().data)

    suspend fun patch(path: String, body: JsonObject): JsonObject =
        unwrap(request(path, method = "PATCH", body = body).single().data)

    suspend fun execute(
        method: String,
        path: String,
        query: Map<String, String?> = emptyMap(),
        body: JsonObject? = null,
        key: String? = null,
    ): JsonObject = unwrap(request(path, query = query, method = method, body = body, key = key).single().data)

    suspend fun upload(metadata: JsonObject, bytes: ByteArray): JsonObject {
        val json = metadata.toString().toByteArray()
        if (json.size > 64 * 1024 || "nodeId" in metadata) fail(INVALID_REQUEST)
        // The original filename belongs in JSON only. Never interpolate it into part headers.
        val form = MultipartBody.Builder().setType(MultipartBody.FORM)
            .addFormDataPart("metadata", null, json.toRequestBody("application/json".toMediaType()))
            .addFormDataPart("file", "file", bytes.toRequestBody("application/octet-stream".toMediaType()))
            .build()
        return unwrap(request("v1/files", method = "POST", form = form).single().data)
    }

    fun events(path: String, after: String?, turnId: String? = null, closeWhenIdle: Boolean? = null,
               closeOnTerminal: Boolean? = null, limit: Int? = null): Flow<Frame> =
        request(path, mapOf(
            "after_event_id" to after, "turn_id" to turnId,
            "close_when_idle" to closeWhenIdle?.toString(), "close_on_terminal" to closeOnTerminal?.toString(),
            "limit" to limit?.toString(),
        ), stream = true)

    fun requireDesktopOrigin() {
        if (!origin.isHttps && origin.host !in setOf("127.0.0.1", "::1", "localhost")) fail(INVALID_REQUEST)
        if (origin.encodedPath != "/" || origin.username.isNotEmpty() || origin.password.isNotEmpty() ||
            origin.query != null || origin.fragment != null) fail(INVALID_REQUEST)
    }

    fun desktop(grant: JsonObject, outgoing: Flow<ByteArray>): Flow<ByteArray> {
        val url = origin.newBuilder().addPathSegments("v1/desktop/stream")
            .addQueryParameter("streamId", grant.required("streamId")).build()
        val site = origin.newBuilder().encodedPath("/").build().toString().removeSuffix("/")
        val request = Request.Builder().url(url).header("Origin", site).build()
        val admission = buildJsonObject {
            put("ticket", grant.required("ticket"))
            put("accessToken", credential?.token ?: fail(INVALID_REQUEST))
        }
        return client.desktopFrames(request, admission, outgoing)
    }

    private fun request(
        path: String,
        query: Map<String, String?> = emptyMap(),
        method: String = "GET",
        form: MultipartBody? = null,
        body: JsonObject? = null,
        key: String? = null,
        stream: Boolean = false,
    ): Flow<Frame> {
        if (query["nodeId"] != null && query["nodeId"] != nodeId) fail(INVALID_REQUEST)
        if (body != null && "nodeId" in body && body.string("nodeId") != nodeId) fail(INVALID_REQUEST)
        val url = origin.newBuilder().addEncodedPathSegments(path)
        query.forEach { (name, value) -> if (value != null) url.addQueryParameter(name, value) }
        val request = Request.Builder().url(url.build())
            .header("Accept", if (stream) "text/event-stream" else "application/json")
        credential?.let { request.header("Authorization", "Bearer ${it.token}") }
        nodeId?.let { request.header("x-talos-computer", it) }
        if (key != null) {
            if (!key.headerSafe()) fail(INVALID_REQUEST)
            request.header("idempotency-key", key)
        }
        if (method != "GET") {
            val payload = form ?: body?.toString()?.toByteArray()?.toRequestBody("application/json".toMediaType())
                ?: ByteArray(0).toRequestBody()
            request.method(method, Mutation(payload))
        }
        return exchange(request.build(), stream).retryWhen { error, attempt ->
            // Connections may have lost its actor cache. Reverify before retrying a read only.
            if (credential == null || method != "GET" || path == "v1/user" ||
                (error as? TalosException)?.reason != UNAUTHORIZED
            ) return@retryWhen false
            if (attempt > 0) {
                // Only a verified Talos account can distinguish an external provider login failure.
                if (path == "v1/models" && (query["agentId"] != null ||
                    query["providerKind"]?.let { it != "kernel" } == true)) {
                    throw TalosException(UNAVAILABLE, "providerAuthenticationRequired")
                }
                return@retryWhen false
            }
            scoped(credential).verifyAccount(credential)
            true
        }
    }

    private fun exchange(request: Request, stream: Boolean): Flow<Frame> = channelFlow {
        val call = client.newCall(request)
        launch(Dispatchers.IO) {
            try {
                call.execute().use { response ->
                    if (!response.isSuccessful) {
                        val code = runCatching {
                            decode<JsonObject>(response.peekBody(65536).string()).obj("error").string("code")
                        }.getOrNull()
                        httpFailure(response.code, code)
                    }
                    val body = response.body ?: fail()
                    if (stream) {
                        if (body.contentType()?.let { "${it.type}/${it.subtype}" } != "text/event-stream") fail()
                        readEvents(body.source()) { send(it) }
                    } else {
                        send(Frame("", body.string()))
                    }
                }
                close()
            } catch (error: IOException) {
                close(error as? TalosException ?: TalosException(NETWORK))
            }
        }
        // Cancellation must interrupt an idle socket as well as a busy producer.
        awaitClose { call.cancel() }
    }

    private fun unwrap(text: String, raw: Boolean = false): JsonObject {
        val json = decode<JsonObject>(text)
        if (raw) return json
        return when (json.string("status")) {
            "success" -> json.obj("data")
            "error" -> httpFailure(200, json.obj("error").string("code"))
            else -> fail()
        }
    }

    private fun httpFailure(status: Int, code: String?): Nothing = throw TalosException(
        when {
            status == 401 -> UNAUTHORIZED
            status == 403 -> FORBIDDEN
            status in 502..504 -> UNAVAILABLE
            code == "unauthenticated" -> UNAUTHORIZED
            code == "permissionDenied" -> FORBIDDEN
            code == "serviceUnavailable" -> UNAVAILABLE
            status == 400 -> INVALID_REQUEST
            else -> INVALID_RESPONSE
        },
        code?.takeIf { it.length in 1..96 && it.all { c -> c.isLetterOrDigit() || c == '_' } },
    )
}

private suspend fun readEvents(source: BufferedSource, emit: suspend (Frame) -> Unit) {
    var event = ""
    val data = StringBuilder()
    var first = true
    while (!source.exhausted()) {
        val raw = source.readUtf8LineStrict(8L * 1024 * 1024)
        val line = if (first) raw.removePrefix("\uFEFF") else raw
        first = false
        if (line.isEmpty()) {
            if (data.isNotEmpty()) {
                val value = data.dropLast(1).toString()
                if (value == "[DONE]") return
                emit(Frame(event, value))
                if (event == "subscription/terminated") return
            }
            event = ""
            data.clear()
        } else {
            val value = line.substringAfter(':', "").removePrefix(" ")
            when (line.substringBefore(':')) {
                "event" -> event = value
                "data" -> {
                    if (data.length + value.length > 8 * 1024 * 1024) fail()
                    data.append(value).append('\n')
                }
            }
        }
    }
}

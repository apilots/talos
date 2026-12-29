package love.talos.sdk

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.flow.retry
import kotlinx.coroutines.flow.single
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.HttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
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
private class Mutation(json: JsonObject?) : RequestBody() {
    private val bytes = json?.toString().orEmpty().toByteArray()
    override fun contentType() = if (bytes.isEmpty()) null else "application/json".toMediaType()
    override fun contentLength() = bytes.size.toLong()
    override fun isOneShot() = true
    override fun writeTo(sink: BufferedSink) {
        sink.write(bytes)
    }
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
    private val nodeId: String? = null,
) {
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
        unwrap(request(path, post = true, body = body, key = key).single().data)

    fun events(path: String, after: String?): Flow<Frame> =
        request(path, mapOf("after_event_id" to after), stream = true)

    private fun request(
        path: String,
        query: Map<String, String?> = emptyMap(),
        post: Boolean = false,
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
        if (post) request.post(Mutation(body))
        return exchange(request.build(), stream).retry(1) { error ->
            // Connections may have lost its actor cache. Reverify before retrying a read only.
            if (credential == null || post || path == "v1/user" ||
                (error as? TalosException)?.reason != UNAUTHORIZED
            ) return@retry false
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
                if (value == "[DONE]" || event == "subscription/terminated") return
                emit(Frame(event, value))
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

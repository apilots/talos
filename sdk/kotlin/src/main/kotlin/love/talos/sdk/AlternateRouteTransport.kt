package love.talos.sdk

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonObject
import okhttp3.Call
import okhttp3.Callback
import okhttp3.ConnectionPool
import okhttp3.EventListener
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.ResponseBody
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.ConnectException
import java.net.NoRouteToHostException
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import javax.net.ssl.SSLException
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

internal class DispatchTracker(
    private val onResponseCode: ((Int) -> Unit)? = null,
) : EventListener() {
    @Volatile
    var dispatched: Boolean = false
        private set

    override fun requestHeadersStart(call: Call) {
        dispatched = true
    }

    override fun requestBodyStart(call: Call) {
        dispatched = true
    }

    override fun responseHeadersStart(call: Call) {
        dispatched = true
    }

    override fun responseHeadersEnd(call: Call, response: Response) {
        if (response.code >= 200) {
            onResponseCode?.invoke(response.code)
        }
    }
}

internal class BoundedErrorBody(private val maxBytes: Int = 65536) {
    private val data = ByteArrayOutputStream()

    @Synchronized
    fun append(bytes: ByteArray, length: Int) {
        val remaining = maxBytes - data.size()
        if (remaining <= 0 || length <= 0) return
        data.write(bytes, 0, minOf(length, remaining))
    }

    @Synchronized
    fun remaining(): Int = (maxBytes - data.size()).coerceAtLeast(0)

    @Synchronized
    fun extractErrorCode(): String? {
        if (data.size() == 0) return null
        return runCatching {
            decode<JsonObject>(data.toByteArray().decodeToString()).obj("error").string("code")
        }.getOrNull()
    }
}

private fun readErrorCode(body: ResponseBody?, sink: BoundedErrorBody? = null): String? {
    val target = sink ?: BoundedErrorBody()
    val source = body?.source() ?: return target.extractErrorCode()
    val chunk = ByteArray(8192)
    try {
        while (true) {
            val limit = target.remaining()
            if (limit <= 0) break
            val read = source.read(chunk, 0, minOf(chunk.size, limit))
            if (read == -1) break
            if (read > 0) target.append(chunk, read)
        }
    } catch (_: IOException) {
        // Parse whatever complete error body was buffered before interruption or cancellation.
    }
    return target.extractErrorCode()
}

internal fun OkHttpClient.withDispatchTracker(tracker: DispatchTracker): OkHttpClient =
    newBuilder().eventListener(tracker).build()

internal fun classifyAlternateThrowable(
    error: Throwable,
    kind: RouteKind,
    dispatched: Boolean,
): TalosRouteException = when (error) {
    is UntrustedDirectPeerException -> TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, kind)
    is SSLException -> TalosRouteException(RouteFailureKind.TLS_VERIFICATION_FAILED, kind)
    is ConnectException -> TalosRouteException(RouteFailureKind.CONNECTION_REFUSED, kind)
    is NoRouteToHostException, is UnknownHostException -> TalosRouteException(RouteFailureKind.NO_LOCAL_ROUTE, kind)
    is SocketTimeoutException -> TalosRouteException(
        if (dispatched) RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR else RouteFailureKind.REACHABILITY_TIMEOUT,
        kind,
    )
    else -> TalosRouteException(RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR, kind)
}

internal val ALTERNATE_ROUTE_ERROR_CODES = setOf(
    "unauthenticated",
    "accessRevoked",
    "permissionDenied",
    "grantInvalidOrConsumed",
    "staleAuthorityEpoch",
    "operationNotAllowed",
    "resourceExpired",
)

internal fun mapAlternateHttpStatus(status: Int, code: String?, kind: RouteKind): IOException = when {
    status in 300..399 -> TalosRouteException(RouteFailureKind.REDIRECT_REJECTED, kind, code)
    code == "eventCursorExpired" -> TalosException(TalosException.Reason.INVALID_RESPONSE, code)
    status == 401 || code == "unauthenticated" -> TalosRouteException(RouteFailureKind.UNAUTHENTICATED, kind, code)
    code == "accessRevoked" -> TalosRouteException(RouteFailureKind.ACCESS_REVOKED, kind, code)
    code == "operationNotAllowed" -> TalosRouteException(RouteFailureKind.OPERATION_NOT_ALLOWED, kind, code)
    code == "grantInvalidOrConsumed" -> TalosRouteException(RouteFailureKind.GRANT_INVALID_OR_CONSUMED, kind, code)
    code == "staleAuthorityEpoch" -> TalosRouteException(RouteFailureKind.STALE_AUTHORITY_EPOCH, kind, code)
    status == 403 || code == "permissionDenied" -> TalosRouteException(RouteFailureKind.ACCESS_DENIED, kind, code)
    status == 410 || code == "resourceExpired" || status in 502..504 ->
        TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, kind, code)
    else -> TalosRouteException(RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR, kind, code)
}

internal class AlternateRouteTransport(
    private val clientFactory: (origin: String, kind: RouteKind) -> OkHttpClient,
) {
    private val clients = ConcurrentHashMap<String, OkHttpClient>()
    private val activeCalls = ConcurrentHashMap<Call, RouteKind>()

    fun cancelAndEvict(kind: RouteKind? = null) {
        val snapshot = activeCalls.entries.filter { kind == null || it.value == kind }.map { it.key }
        for (call in snapshot) {
            activeCalls.remove(call)
            runCatching { call.cancel() }
        }
        if (kind == null) {
            clients.values.forEach { it.connectionPool.evictAll() }
            clients.clear()
        } else {
            val prefix = "$kind|"
            for (key in clients.keys.filter { it.startsWith(prefix) }) {
                clients.remove(key)?.connectionPool?.evictAll()
            }
        }
    }

    internal fun clientFor(origin: String, kind: RouteKind): OkHttpClient =
        clients.computeIfAbsent("$kind|$origin") {
            val client = clientFactory(origin, kind)
            if (kind == RouteKind.DIRECT) {
                client.newBuilder().connectionPool(ConnectionPool(0, 1, TimeUnit.MILLISECONDS)).build()
            } else {
                client
            }
        }

    fun evictOrigin(origin: String, kind: RouteKind) {
        clients["$kind|$origin"]?.connectionPool?.evictAll()
    }

    suspend fun postUnauthenticated(
        origin: String,
        kind: RouteKind,
        path: String,
        bodyJson: String,
        checkActive: () -> Unit,
        observedStatus: AtomicReference<Int?>? = null,
        observedErrorBody: BoundedErrorBody? = null,
    ): JsonObject = withContext(Dispatchers.IO) {
        checkActive()
        val url = origin.toHttpUrl().newBuilder().addEncodedPathSegments(path).build()
        val request = Request.Builder()
            .url(url)
            .header("Accept", "application/json")
            .post(bodyJson.toByteArray().toRequestBody("application/json".toMediaType()))
            .build()
        executeJsonCall(clientFor(origin, kind), request, kind, checkActive, observedStatus, observedErrorBody)
    }

    suspend fun getSessionJson(
        origin: String,
        kind: RouteKind,
        sessionToken: String,
        path: String,
        query: Map<String, String?>,
        signProof: suspend (exactRequestPath: String) -> String,
        checkActive: () -> Unit,
    ): JsonObject = withContext(Dispatchers.IO) {
        checkActive()
        val builder = origin.toHttpUrl().newBuilder().addEncodedPathSegments(path)
        query.forEach { (k, v) -> if (v != null) builder.addQueryParameter(k, v) }
        val url = builder.build()
        val exactRequestPath = url.encodedQuery?.let { "${url.encodedPath}?$it" } ?: url.encodedPath
        val deviceProof = signProof(exactRequestPath)
        checkActive()
        if (deviceProof.isBlank() || !deviceProof.headerSafe()) {
            throw TalosRouteException(RouteFailureKind.HOST_PROOF_INVALID, kind)
        }
        val request = Request.Builder()
            .url(url)
            .header("Accept", "application/json")
            .header("x-talos-route-session", sessionToken)
            .header("x-talos-device-proof", deviceProof)
            .get()
            .build()
        executeJsonCall(clientFor(origin, kind), request, kind, checkActive)
    }

    fun openSessionEvents(
        origin: String,
        kind: RouteKind,
        sessionToken: String,
        path: String,
        query: Map<String, String?>,
        signProof: suspend (exactRequestPath: String) -> String,
        checkActive: () -> Unit,
    ): Flow<Frame> = channelFlow {
        checkActive()
        val builder = origin.toHttpUrl().newBuilder().addEncodedPathSegments(path)
        query.forEach { (name, value) -> if (value != null) builder.addQueryParameter(name, value) }
        val url = builder.build()
        val exactRequestPath = url.encodedQuery?.let { "${url.encodedPath}?$it" } ?: url.encodedPath
        val deviceProof = signProof(exactRequestPath)
        checkActive()
        if (deviceProof.isBlank() || !deviceProof.headerSafe()) {
            throw TalosRouteException(RouteFailureKind.HOST_PROOF_INVALID, kind)
        }
        val request = Request.Builder()
            .url(url)
            .header("Accept", "text/event-stream")
            .header("x-talos-route-session", sessionToken)
            .header("x-talos-device-proof", deviceProof)
            .get()
            .build()
        val tracker = DispatchTracker()
        val call = clientFor(origin, kind).withDispatchTracker(tracker).newCall(request)
        activeCalls[call] = kind
        try {
            checkActive()
        } catch (t: Throwable) {
            activeCalls.remove(call)
            call.cancel()
            throw t
        }
        launch(Dispatchers.IO) {
            try {
                call.execute().use { response ->
                    checkActive()
                    if (response.code in 300..399) {
                        throw TalosRouteException(RouteFailureKind.REDIRECT_REJECTED, kind)
                    }
                    if (!response.isSuccessful) {
                        val code = runCatching {
                            decode<JsonObject>(response.peekBody(65536).string()).obj("error").string("code")
                        }.getOrNull()
                        throw mapAlternateHttpStatus(response.code, code, kind)
                    }
                    val body = response.body
                        ?: throw TalosRouteException(RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR, kind)
                    if (body.contentType()?.let { "${it.type}/${it.subtype}" } != "text/event-stream") {
                        throw TalosRouteException(RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR, kind)
                    }
                    readEvents(body.source()) { frame ->
                        checkActive()
                        send(frame)
                    }
                }
                close()
            } catch (error: Throwable) {
                if (error is CancellationException) {
                    close(error)
                } else {
                    val mapped = try {
                        checkActive()
                        when {
                            !isActive -> CancellationException("Event stream cancelled", error)
                            error is TalosRouteException || error is TalosException -> error
                            else -> classifyAlternateThrowable(error, kind, tracker.dispatched)
                        }
                    } catch (stale: TalosRouteException) {
                        stale
                    }
                    close(mapped)
                }
            } finally {
                activeCalls.remove(call)
            }
        }
        awaitClose {
            activeCalls.remove(call)
            call.cancel()
        }
    }

    private suspend fun executeJsonCall(
        client: OkHttpClient,
        request: Request,
        kind: RouteKind,
        checkActive: () -> Unit,
        observedStatus: AtomicReference<Int?>? = null,
        observedErrorBody: BoundedErrorBody? = null,
    ): JsonObject = suspendCancellableCoroutine { cont ->
        val tracker = DispatchTracker { code ->
            observedStatus?.compareAndSet(null, code)
        }
        val call = client.withDispatchTracker(tracker).newCall(request)
        activeCalls[call] = kind
        try {
            checkActive()
        } catch (t: Throwable) {
            activeCalls.remove(call)
            call.cancel()
            cont.resumeWithException(t)
            return@suspendCancellableCoroutine
        }
        cont.invokeOnCancellation {
            activeCalls.remove(call)
            call.cancel()
        }
        call.enqueue(object : Callback {
            override fun onFailure(call: Call, e: IOException) {
                activeCalls.remove(call)
                if (!cont.isActive) return
                val mapped = try {
                    checkActive()
                    classifyAlternateThrowable(e, kind, tracker.dispatched)
                } catch (stale: TalosRouteException) {
                    stale
                }
                cont.resumeWithException(mapped)
            }

            override fun onResponse(call: Call, response: Response) {
                try {
                    response.use { res ->
                        if (res.code >= 200) observedStatus?.compareAndSet(null, res.code)
                        checkActive()
                        if (res.code in 300..399) {
                            throw TalosRouteException(RouteFailureKind.REDIRECT_REJECTED, kind)
                        }
                        if (!res.isSuccessful) {
                            val code = readErrorCode(res.body, observedErrorBody)
                            checkActive()
                            throw mapAlternateHttpStatus(res.code, code, kind)
                        }
                        val bodyText = res.body?.string() ?: ""
                        checkActive()
                        val json = try {
                            decode<JsonObject>(bodyText)
                        } catch (_: TalosException) {
                            throw TalosRouteException(RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR, kind)
                        }
                        val data = when (json.string("status")) {
                            "success" -> json.obj("data")
                            "error" -> throw mapAlternateHttpStatus(200, json.obj("error").string("code"), kind)
                            else -> throw TalosRouteException(RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR, kind)
                        }
                        if (cont.isActive) cont.resume(data)
                    }
                } catch (t: Throwable) {
                    if (!cont.isActive) return
                    val mapped = if (t is TalosRouteException || t is TalosException || t is CancellationException) {
                        t
                    } else {
                        try {
                            checkActive()
                            classifyAlternateThrowable(t, kind, tracker.dispatched)
                        } catch (stale: TalosRouteException) {
                            stale
                        }
                    }
                    cont.resumeWithException(mapped)
                } finally {
                    activeCalls.remove(call)
                }
            }
        })
    }
}

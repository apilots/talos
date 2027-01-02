package love.talos.sdk

import love.talos.sdk.generated.GatewayPaths
import love.talos.sdk.generated.GatewayOperation
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.job
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.flow.retryWhen
import kotlinx.coroutines.flow.single
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.Call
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
import java.util.concurrent.atomic.AtomicReference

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

internal data class Frame(val event: String, val data: String, val bytes: ByteArray? = null)

internal fun HttpUrl.route(path: String, query: Map<String, String?>): HttpUrl.Builder =
    newBuilder().addEncodedPathSegments(path).apply {
        query.forEach { (name, value) -> if (value != null) addQueryParameter(name, value) }
    }

internal fun HttpUrl.isLoopbackOrigin(): Boolean =
    host in setOf("127.0.0.1", "::1", "localhost")

internal fun HttpUrl.requireGatewayOrigin() {
    if (!isHttps && !isLoopbackOrigin()) fail(INVALID_REQUEST)
    if (encodedPath != "/" || username.isNotEmpty() || password.isNotEmpty() ||
        query != null || fragment != null) fail(INVALID_REQUEST)
}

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
    private val subscriptions: MutableMap<Job, Credential> = mutableMapOf(),
    val routes: ComputerConnectionManager? = null,
    private val owner: Connections? = null,
    private val desktopRoute: ComputerConnectionManager.DesktopRoute? = null,
) {
    val api by lazy { GatewayHttpExecutor(this) }
    val userId get() = credential?.userId ?: fail(INVALID_REQUEST)
    fun discardIdleConnections() = client.connectionPool.evictAll()
    fun anonymous() = if (credential == null) this else Transport(origin, client)
    fun account() = if (nodeId == null) this else scoped(credential ?: fail(INVALID_REQUEST))
    val host get() = origin.host
    suspend fun availableComputers() = (owner ?: Connections(origin)).computers(credential ?: fail(INVALID_REQUEST))
    suspend fun checkConnections() = (owner ?: Connections(origin)).checkService()
    fun forComputer(id: String) = (owner ?: Connections(origin)).gateway(credential ?: fail(INVALID_REQUEST), id)
    fun routed(manager: ComputerConnectionManager?) =
        Transport(origin, client, credential, nodeId, subscriptions, manager, owner)

    suspend fun put(path: String, query: Map<String, String?>, body: JsonObject): JsonObject =
        unwrap(request(path, query, method = "PUT", body = body).single().data)

    fun scoped(account: Credential, computer: String? = null): Transport {
        if (account.userId.isBlank() || !account.token.headerSafe()) fail(INVALID_REQUEST)
        if (computer != null && (!computer.headerSafe() || computer.length > 128)) fail(INVALID_REQUEST)
        return Transport(origin, client, account, computer, subscriptions, owner = owner)
    }

    fun segment(value: String): String =
        origin.newBuilder().addPathSegment(value).build().encodedPathSegments.last()

    suspend fun get(path: String, query: Map<String, String?> = emptyMap(), tags: List<String> = emptyList(),
                    extraHeaders: Map<String, String> = emptyMap()): JsonObject =
        request(path, query, tags = tags, extraHeaders = extraHeaders).single().let { unwrap(it.data, path == GatewayPaths.DISCOVERY_HEALTH) }

    suspend fun post(path: String, body: JsonObject? = null, key: String? = null,
                     extraHeaders: Map<String, String> = emptyMap()): JsonObject =
        unwrap(request(path, method = "POST", body = body, key = key, extraHeaders = extraHeaders).single().data)

    /**
     * Grant issuance POST that detects typed HTTP 503 pre-dispatch drain conflict
     * (`x-talos-route-draining: 1`) on Cloudflare Tunnel grants only.
     * Fails closed on auth errors, ordinary 503s, and all other failures.
     */
    suspend fun postGrant(path: String, body: JsonObject, detectRouteDraining: Boolean): JsonObject =
        unwrap(
            request(
                path = path,
                method = "POST",
                body = body,
                detectRouteDraining = detectRouteDraining,
            ).single().data,
        )

    suspend fun revokeDevice(deviceKeyId: String) {
        if (nodeId != null || credential == null || deviceKeyId.length > 80 ||
            !deviceKeyId.matches(Regex("ed25519-pub:[A-Za-z0-9_-]+"))
        ) {
            fail(INVALID_REQUEST)
        }
        val path = "v1/connections/devices/${segment(deviceKeyId)}"
        val result = unwrap(request(path, method = "DELETE").single().data)
        if (result["revoked"] != JsonPrimitive(true)) fail()
    }

    suspend fun resolveComputer(computerId: String, body: JsonObject, device: RouteDevice?): JsonObject {
        val headers = if (device != null) {
            if (!origin.isHttps || nodeId != null || credential == null) fail(INVALID_REQUEST)
            mapOf("X-Talos-Device-Proof" to device.accessProof(computerId, credential.token))
        } else emptyMap()
        return post("v1/computers/${segment(computerId)}/resolve", body, extraHeaders = headers)
    }

    suspend fun demand(
        path: String,
        body: JsonObject?,
        deviceKeyId: String,
        sign: suspend (String) -> String,
    ): JsonObject {
        val account = credential ?: fail(UNAUTHORIZED)
        if (nodeId != null || !deviceKeyId.headerSafe()) fail(INVALID_REQUEST)
        val builder = Request.Builder().url(origin.route(path, emptyMap()).build())
            .header("Authorization", "Bearer ${account.token}")
            .header("Accept", "application/json")
        if (body == null) {
            builder.header("x-talos-device-key", deviceKeyId).delete(Mutation(ByteArray(0).toRequestBody()))
        } else {
            builder.post(Mutation(body.toString().encodeToByteArray().toRequestBody("application/json".toMediaType())))
        }
        val proof = sign(builder.build().computerBinding())
        if (!proof.headerSafe()) throw TalosRouteException(RouteFailureKind.UNAUTHENTICATED)
        val signed = builder.header("x-talos-device-proof", proof).build()
        return unwrap(exchange(signed, stream = false, range = null, detectRouteDraining = false).single().data)
    }

    suspend fun execute(
        method: String,
        path: String,
        query: Map<String, String?> = emptyMap(),
        body: JsonObject? = null,
        key: String? = null,
    ): JsonObject = unwrap(request(path, query = query, method = method, body = body, key = key).single().data)

    suspend fun upload(metadata: JsonObject, bytes: ByteArray, path: String = GatewayOperation.FILE_UPLOAD.route.path.removePrefix("/")): JsonObject {
        val json = metadata.toString().toByteArray()
        if (json.size > 64 * 1024 || "nodeId" in metadata) fail(INVALID_REQUEST)
        // The original filename belongs in JSON only. Never interpolate it into part headers.
        val form = MultipartBody.Builder().setType(MultipartBody.FORM)
            .addFormDataPart("metadata", null, json.toRequestBody("application/json".toMediaType()))
            .addFormDataPart("file", "file", bytes.copyOf().toRequestBody("application/octet-stream".toMediaType()))
            .build()
        return unwrap(request(path, method = "POST", form = form).single().data)
    }

    // Track the whole subscription, including timeline reconnects and recovery reads.
    // Only the SDK producer belongs to this registry. Never cancel the caller's job.
    fun <T> subscription(source: Flow<T>): Flow<T> = channelFlow {
        val job = coroutineContext.job
        synchronized(subscriptions) { subscriptions[job] = credential ?: fail(INVALID_REQUEST) }
        try {
            source.collect { send(it) }
        } finally {
            synchronized(subscriptions) { subscriptions.remove(job) }
        }
    }.buffer(0)

    fun cancelSubscriptions() {
        val account = credential ?: fail(INVALID_REQUEST)
        owner?.invalidateAccount(account)
        cancelSubscriptionsFor(account)
    }

    internal fun invalidateOwnerAccount(account: Credential) {
        owner?.invalidateAccount(account)
    }

    internal fun cancelSubscriptionsFor(account: Credential) {
        val jobs = synchronized(subscriptions) {
            subscriptions.filterValues { it.userId == account.userId && it.token == account.token }.keys.toList()
        }
        jobs.forEach { it.cancel() }
    }

    internal fun cancelSubscriptionsExcept(account: Credential?) {
        val jobs = synchronized(subscriptions) {
            subscriptions.filterValues {
                account == null || it.userId != account.userId || it.token != account.token
            }.keys.toList()
        }
        jobs.forEach { it.cancel() }
    }

    fun events(sessionId: String, after: String?, turnId: String? = null, closeWhenIdle: Boolean? = null,
               closeOnTerminal: Boolean? = null, limit: Int? = null): Flow<Frame> {
        val path = GatewayPaths.STREAM_SESSION_EVENTS.replace("{sessionId}", segment(sessionId))
        val query = mapOf(
            "after_event_id" to after, "turn_id" to turnId,
            "close_when_idle" to closeWhenIdle?.toString(), "close_on_terminal" to closeOnTerminal?.toString(),
            "limit" to limit?.toString(),
        )
        return routes?.executePilotEvents(sessionId, path, query) ?: request(path, query, stream = true)
    }

    fun nativeEvents(path: String, query: Map<String, String?>, headers: Map<String, String>) =
        request(path, query, stream = true, extraHeaders = headers)

    fun desktopAttempt(): Transport {
        origin.requireGatewayOrigin()
        if (routes == null) return this
        return Transport(origin, client, credential, nodeId, subscriptions, routes, owner, routes.DesktopRoute())
    }

    fun validateTarget(payload: JsonObject) {
        val owner = nodeId ?: return
        val targets = listOf(
            payload["nodeId"], payload["computerId"],
            (payload["agentRef"] as? JsonObject)?.get("nodeId"),
            (payload["source"] as? JsonObject)?.get("nodeId"),
        )
        if (targets.any { it != null && it !is JsonNull && it != JsonPrimitive(owner) }) fail(INVALID_REQUEST)
    }

    suspend fun dispatch(method: String, params: JsonObject, key: String? = null): JsonObject {
        validateTarget(params)
        return post(GatewayPaths.TRANSFER_APP_REQUEST, buildJsonObject {
            put("method", method)
            put("params", params)
        }, key)
    }

    suspend fun text(path: String, query: Map<String, String?>) = request(path, query, accept = "text/plain").single().data

    suspend fun range(path: String, range: LongRange): ByteArray {
        if (range.first < 0 || range.isEmpty() || range.last - range.first >= Int.MAX_VALUE) fail(INVALID_REQUEST)
        return request(path, range = range, accept = "*/*").single().bytes ?: fail()
    }

    fun desktop(grant: JsonObject, outgoing: Flow<ByteArray>): Flow<ByteArray> = channelFlow {
        val url = origin.newBuilder().addPathSegments(GatewayPaths.STREAM_DESKTOP)
            .addQueryParameter("streamId", grant.required("streamId")).build()
        val site = origin.newBuilder().encodedPath("/").build().toString().removeSuffix("/")
        val request = Request.Builder().url(url).header("Origin", site).build()
        val ticket = grant.required("ticket")
        if (routes != null && desktopRoute == null) fail(INVALID_REQUEST)
        val worker = launch {
            var product: ComputerConnectionManager.ProductRequest? = null
            try {
                val job = coroutineContext.job
                product = desktopRoute?.prepare(request, client, job, ticket)
                val signed = product?.request ?: request
                val session = signed.header("x-talos-route-session")
                val admission = buildJsonObject {
                    put("ticket", ticket)
                    if (session == null) {
                        put("accessToken", credential?.token ?: fail(INVALID_REQUEST))
                        if (desktopRoute != null) {
                            put(
                                "deviceProof",
                                signed.header("x-talos-device-proof")
                                    ?: throw TalosRouteException(RouteFailureKind.UNAUTHENTICATED),
                            )
                        }
                    } else {
                        put("routeSession", session)
                        put("deviceProof", signed.header("x-talos-device-proof") ?: fail(INVALID_REQUEST))
                    }
                }
                val upgrade = if (session == null) request else Request.Builder().url(signed.url).build()
                product?.check?.invoke()
                val alternateKind = product?.routeKind?.takeIf { it != RouteKind.NATIVE }
                (product?.client ?: client).desktopFrames(
                    upgrade,
                    admission,
                    outgoing,
                    alternateKind = alternateKind,
                    onAlternateFailure = { kind -> product?.onFailure?.invoke(kind) },
                ) { socket, payload ->
                    if (desktopRoute == null) socket.send(payload)
                    else desktopRoute.admit(job) { socket.send(payload) }
                }.collect { send(it) }
                close()
            } catch (error: CancellationException) {
                if (!this@channelFlow.isActive) {
                    close(error)
                } else {
                    val activeFailure = runCatching { product?.check?.invoke() }.exceptionOrNull()
                    close(
                        when {
                            activeFailure is TalosRouteException -> activeFailure
                            routes?.isRevoked == true -> TalosRouteException(RouteFailureKind.ACCESS_REVOKED, product?.routeKind)
                            product != null && product.routeKind != RouteKind.NATIVE ->
                                TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, product.routeKind)
                            else -> TalosException(NETWORK)
                        },
                    )
                }
            } catch (error: Throwable) {
                close(error)
            }
        }
        awaitClose { worker.cancel() }
    }

    private fun request(
        path: String,
        query: Map<String, String?> = emptyMap(),
        method: String = "GET",
        form: MultipartBody? = null,
        body: JsonObject? = null,
        key: String? = null,
        stream: Boolean = false,
        tags: List<String> = emptyList(),
        range: LongRange? = null,
        accept: String = "application/json",
        extraHeaders: Map<String, String> = emptyMap(),
        detectRouteDraining: Boolean = false,
    ): Flow<Frame> {
        if (nodeId != null && query["nodeId"] != null && query["nodeId"] != nodeId) fail(INVALID_REQUEST)
        if (nodeId != null && body != null && "nodeId" in body && body.string("nodeId") != nodeId) fail(INVALID_REQUEST)
        val url = origin.route(path, query)
        tags.forEach { url.addQueryParameter("tag", it) }
        val request = Request.Builder().url(url.build())
            .header("Accept", if (stream) "text/event-stream" else accept)
        range?.let { request.header("Range", "bytes=${it.first}-${it.last}") }
        credential?.let { request.header("Authorization", "Bearer ${it.token}") }
        nodeId?.let { request.header("x-talos-computer", it) }
        for ((name, value) in extraHeaders) {
            if (!name.headerSafe() || !value.headerSafe()) fail(INVALID_REQUEST)
            request.header(name, value)
        }
        if (key != null) {
            if (!key.headerSafe()) fail(INVALID_REQUEST)
            request.header("idempotency-key", key)
        }
        if (method != "GET") {
            val payload = form ?: body?.toString()?.toByteArray()?.toRequestBody("application/json".toMediaType())
                ?: ByteArray(0).toRequestBody()
            request.method(method, Mutation(payload))
        }
        return exchange(request.build(), stream, range, detectRouteDraining).retryWhen { error, attempt ->
            val externalModelList = method == "GET" &&
                path == GatewayOperation.MODEL_LIST.route.path.removePrefix("/") &&
                (query["agentId"] != null || query["providerKind"]?.let { it != "kernel" } == true)
            if (credential != null && externalModelList &&
                error is TalosRouteException &&
                error.failureKind == RouteFailureKind.UNAUTHENTICATED &&
                (error.routeKind == RouteKind.DIRECT || error.routeKind == RouteKind.TUNNEL) &&
                error.reason != UNAUTHORIZED
            ) {
                // Verify the Talos account with Control before mapping an alternate-route 401 to external provider auth.
                scoped(credential).verifyAccount(credential)
                throw TalosException(UNAVAILABLE, "providerAuthenticationRequired")
            }
            // Connections may have lost its actor cache. Reverify before retrying a read only.
            if (credential == null || method != "GET" || path == GatewayOperation.USER_CURRENT.route.path.removePrefix("/") ||
                error is TalosRouteException || (error as? TalosException)?.reason != UNAUTHORIZED
            ) return@retryWhen false
            if (attempt > 0) {
                // Only a verified Talos account can distinguish an external provider login failure.
                if (externalModelList) {
                    throw TalosException(UNAVAILABLE, "providerAuthenticationRequired")
                }
                return@retryWhen false
            }
            scoped(credential).verifyAccount(credential)
            true
        }
    }

    private fun exchange(request: Request, stream: Boolean, range: LongRange?, detectRouteDraining: Boolean): Flow<Frame> = channelFlow {
        val currentCall = AtomicReference<Call?>(null)
        val worker = launch(Dispatchers.IO) {
            var skipDirect = false
            while (true) {
                ensureActive()
                var product: ComputerConnectionManager.ProductRequest? = null
                val tracker = DispatchTracker()
                var call: Call? = null
                var cancelHandle: kotlinx.coroutines.DisposableHandle? = null
                try {
                    product = desktopRoute?.prepare(request, client, coroutineContext.job, skipDirect = skipDirect)
                        ?: routes?.prepareProduct(request, client, coroutineContext.job, skipDirect = skipDirect)
                    val signed = product?.request ?: request
                    val alternate = product != null && product.routeKind != RouteKind.NATIVE
                    val baseClient = product?.client ?: client
                    val callClient = if (alternate) baseClient.withDispatchTracker(tracker) else baseClient
                    val nextCall = callClient.newCall(signed)
                    call = nextCall
                    currentCall.set(nextCall)
                    cancelHandle = coroutineContext.job.invokeOnCompletion { nextCall.cancel() }
                    product?.check?.invoke()
                    ensureActive()
                    nextCall.execute().use { response ->
                        product?.check?.invoke()
                        if (alternate && response.code in 300..399) {
                            throw TalosRouteException(RouteFailureKind.REDIRECT_REJECTED, product!!.routeKind)
                        }
                        if (!response.isSuccessful) {
                            val errorObj = runCatching {
                                decode<JsonObject>(response.peekBody(65536).string()).obj("error")
                            }.getOrNull()
                            val code = errorObj?.string("code")
                            val message = errorObj?.string("message")
                            if (alternate && (response.code == 401 || response.code == 403 ||
                                    (response.code == 410 && code != "eventCursorExpired") ||
                                    response.code in 502..504 ||
                                    code in ALTERNATE_ROUTE_ERROR_CODES)
                            ) {
                                throw mapAlternateHttpStatus(response.code, code, product!!.routeKind)
                            }
                            if (detectRouteDraining &&
                                response.code == 503 &&
                                response.header(HEADER_ROUTE_DRAINING)?.trim() == "1" &&
                                (code == null || code == "serviceUnavailable") &&
                                message?.lowercase()?.contains("revoked") != true
                            ) {
                                val retryAfterMs = response.header("Retry-After")?.trim()?.toLongOrNull()
                                    ?.takeIf { it >= 0L }?.times(1000L)
                                throw TalosRouteException(
                                    failureKind = RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED,
                                    routeKind = RouteKind.TUNNEL,
                                    code = code,
                                    routeDraining = true,
                                    retryAfterMs = retryAfterMs,
                                )
                            }
                            httpFailure(response.code, code)
                        }
                        val body = response.body ?: fail()
                        if (range != null) {
                            if (response.code != 206) fail()
                            val header = response.header("Content-Range") ?: fail()
                            val total = header.substringAfter('/').toLongOrNull() ?: fail()
                            val end = minOf(range.last, total - 1)
                            if (total <= range.first || header != "bytes ${range.first}-$end/$total") fail()
                            val size = end - range.first + 1
                            val source = body.source()
                            if (source.request(size + 1) || source.buffer.size != size) fail()
                            send(Frame("", "", source.readByteArray(size)))
                        } else if (stream) {
                            if (body.contentType()?.let { "${it.type}/${it.subtype}" } != "text/event-stream") fail()
                            readEvents(body.source()) { send(it) }
                        } else {
                            val text = body.string()
                            if (alternate) {
                                val errorCode = runCatching {
                                    val json = decode<JsonObject>(text)
                                    if (json.string("status") == "error") json.obj("error").string("code") else null
                                }.getOrNull()
                                if (errorCode in ALTERNATE_ROUTE_ERROR_CODES) {
                                    throw mapAlternateHttpStatus(response.code, errorCode, product!!.routeKind)
                                }
                            }
                            send(Frame("", text))
                        }
                    }
                    close()
                    return@launch
                } catch (error: CancellationException) {
                    if (!this@channelFlow.isActive) {
                        close(error)
                    } else {
                        val activeProduct = product
                        val activeFailure = runCatching { activeProduct?.check?.invoke() }.exceptionOrNull()
                        close(
                            when {
                                activeFailure is TalosRouteException -> activeFailure
                                routes?.isRevoked == true -> TalosRouteException(RouteFailureKind.ACCESS_REVOKED, activeProduct?.routeKind)
                                activeProduct != null && activeProduct.routeKind != RouteKind.NATIVE ->
                                    TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, activeProduct.routeKind)
                                else -> TalosException(NETWORK)
                            },
                        )
                    }
                    return@launch
                } catch (error: IOException) {
                    val activeProduct = product
                    val alternate = activeProduct != null && activeProduct.routeKind != RouteKind.NATIVE
                    if (!this@channelFlow.isActive) {
                        close(CancellationException("Request cancelled", error))
                        return@launch
                    }
                    val failure = if (alternate) {
                        val routeKind = activeProduct!!.routeKind
                        val classified = when (error) {
                            is TalosRouteException -> error
                            is TalosException -> error
                            else -> {
                                val activeFailure = runCatching { activeProduct.check.invoke() }.exceptionOrNull()
                                when {
                                    activeFailure is TalosRouteException -> activeFailure
                                    !isActive -> TalosRouteException(
                                        if (routes?.isRevoked == true) RouteFailureKind.ACCESS_REVOKED
                                        else RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH,
                                        routeKind,
                                    )
                                    else -> classifyAlternateThrowable(error, routeKind, tracker.dispatched)
                                }
                            }
                        }
                        if (classified is TalosRouteException) {
                            activeProduct.onFailure(classified.failureKind)
                            val canFallback = this@channelFlow.isActive &&
                                isActive &&
                                !skipDirect &&
                                routeKind == RouteKind.DIRECT &&
                                !tracker.dispatched &&
                                classified.failureKind.permitsVerifiedPreDispatchFallback
                            if (canFallback) {
                                desktopRoute?.resetUnpinned()
                                skipDirect = true
                                continue
                            }
                        }
                        classified
                    } else {
                        when (error) {
                            is TalosRouteException -> error
                            is TalosException -> error
                            else -> {
                                val activeFailure = runCatching { activeProduct?.check?.invoke() }.exceptionOrNull()
                                when {
                                    activeFailure is TalosRouteException -> activeFailure
                                    routes?.isRevoked == true -> TalosRouteException(RouteFailureKind.ACCESS_REVOKED, RouteKind.NATIVE)
                                    else -> TalosException(NETWORK)
                                }
                            }
                        }
                    }
                    close(failure)
                    return@launch
                } finally {
                    cancelHandle?.dispose()
                    if (call != null) currentCall.compareAndSet(call, null)
                }
            }
        }
        // Cancellation must interrupt an idle socket as well as a busy producer.
        awaitClose {
            currentCall.get()?.cancel()
            worker.cancel()
        }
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

    fun terminationReason(data: JsonObject, sessionId: String): String {
        if ("sessionId" in data && data.required("sessionId") != sessionId) fail()
        val reason = data.required("reason")
        val code = when (data["error"]) {
            null, JsonNull -> null
            else -> data.obj("error").required("code")
        }
        when (reason) {
            "completed", "session_deleted" -> if (code == null) return reason
            "interrupted", "lagged", "slow_consumer" -> if (code == null || code == "serviceUnavailable") return reason
        }
        if (code != null) httpFailure(200, code)
        throw TalosException(UNAVAILABLE, reason)
    }

    private fun httpFailure(status: Int, code: String?): Nothing = throw TalosException(
        when {
            code == "accessRevoked" || code == "operationNotAllowed" -> FORBIDDEN
            status == 401 -> UNAUTHORIZED
            status == 403 -> FORBIDDEN
            status in 502..504 -> UNAVAILABLE
            code == "unauthenticated" || code == "unauthorized" -> UNAUTHORIZED
            code == "permissionDenied" -> FORBIDDEN
            code == "serviceUnavailable" -> UNAVAILABLE
            status == 400 -> INVALID_REQUEST
            else -> INVALID_RESPONSE
        },
        code?.takeIf { it.length in 1..96 && it.all { c -> c.isLetterOrDigit() || c == '_' } },
    )
}

internal suspend fun readEvents(source: BufferedSource, emit: suspend (Frame) -> Unit) {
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

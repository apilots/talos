package love.talos.sdk

import love.talos.sdk.generated.GatewayOperation
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.Request
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.JsonObject
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

internal const val DEFAULT_MAX_ROUTE_CACHE_ENTRIES: Int = 64

internal class ComputerConnectionManager(
    private val controlTransport: Transport,
    private val nativeTransport: Transport,
    private val nodeId: String,
    internal val tokenFingerprint: String,
    suppliedConfig: ComputerRoutesConfig?,
    private val automaticDevice: (() -> ComputerRoutesConfig)?,
    private val modeProvider: suspend () -> NegotiatedRouteMode,
    maxCacheEntries: Int = DEFAULT_MAX_ROUTE_CACHE_ENTRIES,
) {
    private val maxCacheEntries: Int = maxCacheEntries.coerceAtLeast(1)
    private val revoked = AtomicBoolean(false)
    private val scopeGeneration = AtomicLong(1L)
    private val networkGeneration = AtomicLong(1L)
    private val settings = lazy {
        suppliedConfig ?: try {
            requireNotNull(automaticDevice).invoke()
        } catch (e: CancellationException) {
            throw e
        } catch (e: TalosRouteException) {
            throw e
        } catch (_: Exception) {
            throw TalosRouteException(RouteFailureKind.PLATFORM_VERIFICATION_UNAVAILABLE)
        }
    }
    private val config by settings
    private val automaticSigner: RouteDevice?
        get() = if (automaticDevice != null) config.nativeDeviceSigner as RouteDevice else null
    private val alternate = AlternateRouteTransport { origin, kind -> config.buildAlternateClient(origin, kind) }

    private suspend fun mode(gen: Long): NegotiatedRouteMode {
        val result = modeProvider()
        checkScope(gen)
        if (result is NegotiatedRouteMode.RouteAware && automaticDevice != null && !settings.isInitialized()) {
            withContext(kotlinx.coroutines.Dispatchers.IO) { settings.value }
            checkScope(gen)
        }
        return result
    }

    internal val isRevoked: Boolean get() = revoked.get()

    private data class ResolveKey(
        val deviceKeyId: String,
        val targetSessionId: String,
        val operations: List<RouteOperation>,
        val lanDirectVersion: Int?,
        val networkGen: Long,
        val scopeGen: Long,
    )

    private data class CachedResolve(
        val response: ResolveComputerRouteResponse,
        val expiresMonoMs: Long,
        var lastAccess: Long,
    )

    private data class SuppressionKey(
        val routeId: String,
        val revision: Long,
        val networkGen: Long,
    )

    private data class CachedSuppression(
        val untilMonoMs: Long,
        var lastAccess: Long,
    )

    private data class SessionKey(
        val deviceKeyId: String,
        val targetSessionId: String,
        val operation: RouteOperation,
        val routeId: String,
        val routeKind: RouteKind,
        val origin: String,
        val deploymentRevision: Long,
        val bindingRevision: Long,
        val hostIncarnation: String,
        val authorityEpoch: String,
        val hostKeyRef: String,
        val networkGen: Long,
    )

    private data class ActiveRouteSession(
        val routeSessionId: String,
        val sessionToken: String,
        val routeId: String,
        val routeKind: RouteKind,
        val origin: String,
        val allowedOperations: Set<RouteOperation>,
        val expiresAt: Long,
        val scopeGen: Long,
        val networkGen: Long,
        val key: SessionKey,
        var lastAccess: Long = 0L,
    )

    private sealed interface SelectedRoute {
        data class Native(val negotiatedFallback: Boolean) : SelectedRoute
        data class Alternate(val session: ActiveRouteSession) : SelectedRoute
    }

    private class CoalescedOwnerCancelledException : Exception()

    private class DemandLease(
        val demandId: String,
        val gen: Long,
        var holders: Int,
        var released: Boolean = false,
    )

    private class InflightDemand(
        val deferred: CompletableDeferred<Pair<DemandLease, ResolveComputerRouteResponse>> = CompletableDeferred(),
        var waiters: Int = 1,
        var lease: DemandLease? = null,
    )

    private data class ResetSnapshot(
        val jobs: List<Job>,
        val resolves: List<CompletableDeferred<ResolveComputerRouteResponse>>,
        val demands: List<CompletableDeferred<Pair<DemandLease, ResolveComputerRouteResponse>>>,
        val sessions: List<CompletableDeferred<ActiveRouteSession?>>,
    )

    private var cacheTick: Long = 0L
    private val resolveCache = HashMap<ResolveKey, CachedResolve>()
    private val inflightResolves = HashMap<ResolveKey, CompletableDeferred<ResolveComputerRouteResponse>>()
    private val inflightDemands = HashMap<ResolveKey, InflightDemand>()
    private val inflightSessions = HashMap<SessionKey, CompletableDeferred<ActiveRouteSession?>>()
    private val suppressions = HashMap<SuppressionKey, CachedSuppression>()
    private val sessions = HashMap<SessionKey, ActiveRouteSession>()

    internal fun cacheCounts(): Triple<Int, Int, Int> = synchronized(this) {
        Triple(resolveCache.size, sessions.size, suppressions.size)
    }

    private enum class Lifetime { NETWORK, ACCOUNT }
    private val activeProducts = mutableMapOf<Job, Lifetime>()

    internal class ProductRequest(
        val request: Request,
        val client: OkHttpClient,
        val routeKind: RouteKind,
        val check: () -> Unit,
        val onFailure: (RouteFailureKind) -> Unit = {},
    )

    // One instance per collection. A grant can only be redeemed on its issuing attachment.
    inner class DesktopRoute {
        private val generation = scopeGeneration.get()
        private val network = networkGeneration.get()
        private var issuer: SelectedRoute? = null
        private var pinned = false

        private fun checkLocked() {
            checkScope(generation)
            if (networkGeneration.get() != network) {
                throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH)
            }
            val session = (issuer as? SelectedRoute.Alternate)?.session ?: return
            if (session.expiresAt <= config.clock.nowEpochSecs() || sessions[session.key] !== session) {
                throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, session.routeKind)
            }
        }

        private fun check() = synchronized(this@ComputerConnectionManager) { checkLocked() }

        // OkHttp enqueues the text frame synchronously. Serialize that handoff with
        // network changes and revocation so a cancelled admission cannot become active.
        fun admit(job: Job, send: () -> Boolean): Boolean = synchronized(this@ComputerConnectionManager) {
            checkLocked()
            if (!job.isActive || activeProducts[job] != Lifetime.NETWORK || issuer == null) {
                throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH)
            }
            if (!send()) return@synchronized false
            checkLocked()
            if ((issuer as? SelectedRoute.Alternate)?.session?.routeKind != RouteKind.DIRECT) {
                activeProducts[job] = Lifetime.ACCOUNT
            }
            true
        }

        fun resetUnpinned() = synchronized(this@ComputerConnectionManager) {
            if (!pinned) issuer = null
        }

        suspend fun prepare(
            request: Request,
            client: OkHttpClient,
            job: Job,
            ticket: String? = null,
            skipDirect: Boolean = false,
        ): ProductRequest {
            val currentIssuer = synchronized(this@ComputerConnectionManager) {
                checkLocked()
                if ((ticket == null) != (issuer == null)) fail(TalosException.Reason.INVALID_REQUEST)
                if (ticket != null) pinned = true
                issuer
            }
            val product = prepareProduct(request, client, job, ticket, currentIssuer, skipDirect, isDesktop = true) { selected ->
                synchronized(this@ComputerConnectionManager) { issuer = selected }
            }
            check()
            return product
        }
    }

    suspend fun prepareProduct(
        request: Request,
        client: OkHttpClient,
        job: Job,
        skipDirect: Boolean = false,
    ): ProductRequest = prepareProduct(request, client, job, null, null, skipDirect, isDesktop = false) {}

    private suspend fun prepareProduct(
        request: Request, client: OkHttpClient, job: Job, ticket: String?,
        pinned: SelectedRoute?, skipDirect: Boolean, isDesktop: Boolean, onSelected: (SelectedRoute) -> Unit,
    ): ProductRequest {
        val gen = scopeGeneration.get()
        checkScope(gen)
        val mode = mode(gen)
        val signer = if (mode is NegotiatedRouteMode.RouteAware) config.nativeDeviceSigner else null
        // Older injected adapters support session reads only on restricted ingress.
        if (mode is NegotiatedRouteMode.LegacyNative || signer == null) {
            if (ticket != null && mode is NegotiatedRouteMode.RouteAware) {
                throw TalosRouteException(RouteFailureKind.UNAUTHENTICATED)
            }
            if (mode is NegotiatedRouteMode.RouteAware && mode.publicForwarder == PublicForwarderKind.CLOUDFLARE) {
                throw TalosRouteException(RouteFailureKind.OPERATION_NOT_ALLOWED)
            }
            onSelected(SelectedRoute.Native(false))
            val product = ProductRequest(request, client, RouteKind.NATIVE, { checkScope(gen) })
            if (ticket != null) track(job, product, networkBound = true)
            return product
        }
        if (mode !is NegotiatedRouteMode.RouteAware) throw TalosRouteException(RouteFailureKind.UPGRADE_REQUIRED)
        val operation = RouteOperation.COMPUTER_REQUEST
        val target = "@computer"
        val selected = pinned ?: if (request.header("x-talos-route-fallback") != null ||
            (mode.publicForwarder == PublicForwarderKind.NATIVE && mode.lanDirectVersion == null && automaticDevice == null)
        ) {
            // Already selected by the session read path.
            SelectedRoute.Native(true)
        } else selectRoute(operation, target, gen, skipDirect = skipDirect)
        checkScope(gen)
        onSelected(selected)
        val result = when (selected) {
            is SelectedRoute.Native -> {
                val proof = signer.signNative(nodeId, config.deviceKeyId, request.computerBinding(ticket))
                if (!proof.headerSafe()) throw TalosRouteException(RouteFailureKind.UNAUTHENTICATED)
                val signed = request.newBuilder()
                    .header("x-talos-route-fallback", if (mode.lanDirectVersion != null) "lan-miss" else "native")
                    .header("x-talos-device-key", config.deviceKeyId)
                    .header("x-talos-device-proof", proof)
                    .build()
                ProductRequest(signed, client, RouteKind.NATIVE, { checkScope(gen) })
            }
            is SelectedRoute.Alternate -> {
                val session = selected.session
                val proof = signRequestProof(session, operation, target, request.computerBinding(ticket))
                if (!proof.headerSafe()) throw TalosRouteException(RouteFailureKind.UNAUTHENTICATED)
                val url = session.origin.toHttpUrl().newBuilder()
                    .encodedPath(request.url.encodedPath).encodedQuery(request.url.encodedQuery).build()
                // Rebuild from an allowlist. No Control bearer, cookies, or fallback headers.
                val builder = Request.Builder().url(url).method(request.method, request.body)
                for (name in listOf("Accept", "Range")) {
                    request.header(name)?.let { builder.header(name, it) }
                }
                val signed = builder.header("x-talos-route-session", session.sessionToken)
                    .header("x-talos-route-operation", "computerRequest")
                    .header("x-talos-device-proof", proof).build()
                ProductRequest(
                    signed,
                    alternate.clientFor(session.origin, session.routeKind),
                    session.routeKind,
                    { checkActive(gen, session.routeKind, session.networkGen) },
                    { kind -> handleSessionFailure(session, kind) },
                )
            }
        }
        track(job, result, networkBound = isDesktop || result.routeKind == RouteKind.DIRECT)
        return result
    }

    private fun track(job: Job, product: ProductRequest, networkBound: Boolean) {
        synchronized(this) {
            product.check()
            activeProducts[job] = if (networkBound) Lifetime.NETWORK else Lifetime.ACCOUNT
        }
        job.invokeOnCompletion { synchronized(this) { activeProducts.remove(job) } }
    }

    suspend fun executePilotJson(
        operation: RouteOperation,
        sessionId: String,
        path: String,
        query: Map<String, String?> = emptyMap(),
    ): JsonObject {
        val gen = scopeGeneration.get()
        checkScope(gen)
        val selected = selectRoute(operation, sessionId, gen, skipDirect = false)
        checkScope(gen)
        return when (selected) {
            is SelectedRoute.Native -> nativeRead(selected, operation, sessionId, path, query).also {
                checkScope(gen)
            }
            is SelectedRoute.Alternate -> executeOnAlternateWithDirectRetry(
                session = selected.session,
                operation = operation,
                sessionId = sessionId,
                path = path,
                query = query,
                gen = gen,
            )
        }
    }

    private suspend fun nativeRead(
        selected: SelectedRoute.Native,
        operation: RouteOperation,
        sessionId: String,
        path: String,
        query: Map<String, String?>,
    ): JsonObject {
        val headers = nativeHeaders(selected.negotiatedFallback)
        if (operation == RouteOperation.SESSION_QUEUE_READ) {
            return nativeTransport.routed(this).post(
                GatewayOperation.MESSAGE_QUEUE_LIST.route.path.removePrefix("/"),
                queryParams("sessionId" to sessionId), extraHeaders = headers,
            )
        }
        return nativeTransport.routed(this).get(path, query, extraHeaders = headers)
    }

    fun executePilotEvents(
        sessionId: String,
        path: String,
        query: Map<String, String?>,
    ): Flow<Frame> = channelFlow {
        val gen = scopeGeneration.get()
        checkScope(gen)
        val selected = selectRoute(RouteOperation.SESSION_EVENTS_SUBSCRIBE, sessionId, gen, skipDirect = false)
        checkScope(gen)
        when (selected) {
            is SelectedRoute.Native -> {
                nativeTransport.routed(this@ComputerConnectionManager).nativeEvents(path, query, nativeHeaders(selected.negotiatedFallback)).collect {
                    checkScope(gen)
                    send(it)
                }
            }
            is SelectedRoute.Alternate -> {
                val s = selected.session
                var emitted = false
                try {
                    openAlternateEvents(s, sessionId, path, query, gen).collect {
                        checkScope(gen)
                        emitted = true
                        send(it)
                    }
                } catch (e: TalosRouteException) {
                    handleSessionFailure(s, e.failureKind)
                    val canFallback = s.routeKind == RouteKind.DIRECT &&
                        !emitted &&
                        networkGeneration.get() == s.networkGen &&
                        e.failureKind.permitsVerifiedPreDispatchFallback
                    if (!canFallback) throw e
                    checkScope(gen)
                    val fallback = selectRoute(RouteOperation.SESSION_EVENTS_SUBSCRIBE, sessionId, gen, skipDirect = true)
                    checkScope(gen)
                    when (fallback) {
                        is SelectedRoute.Native -> {
                            nativeTransport.routed(this@ComputerConnectionManager)
                                .nativeEvents(path, query, nativeHeaders(fallback.negotiatedFallback))
                                .collect {
                                    checkScope(gen)
                                    send(it)
                                }
                        }
                        is SelectedRoute.Alternate -> {
                            try {
                                openAlternateEvents(fallback.session, sessionId, path, query, gen).collect {
                                    checkScope(gen)
                                    send(it)
                                }
                            } catch (fallbackError: TalosRouteException) {
                                handleSessionFailure(fallback.session, fallbackError.failureKind)
                                throw fallbackError
                            }
                        }
                    }
                }
            }
        }
    }

    private fun openAlternateEvents(
        session: ActiveRouteSession,
        sessionId: String,
        path: String,
        query: Map<String, String?>,
        gen: Long,
    ): Flow<Frame> = alternate.openSessionEvents(
        origin = session.origin,
        kind = session.routeKind,
        sessionToken = session.sessionToken,
        path = path,
        query = query,
        signProof = { exactPath -> signRequestProof(session, RouteOperation.SESSION_EVENTS_SUBSCRIBE, sessionId, exactPath) },
        checkActive = { checkActive(gen, session.routeKind, session.networkGen) },
    )

    fun onNetworkChanged() = resetLocalState(revoke = false)

    fun revokeDevice(deviceKeyId: String) {
        if (settings.isInitialized() && config.deviceKeyId == deviceKeyId) invalidate()
    }

    fun invalidate() = resetLocalState(revoke = true)

    private fun resetLocalState(revoke: Boolean) {
        val failure = if (revoke) {
            TalosRouteException(RouteFailureKind.ACCESS_REVOKED)
        } else {
            TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, RouteKind.DIRECT)
        }
        val snapshot = synchronized(this) {
            if (revoke) {
                revoked.set(true)
                scopeGeneration.incrementAndGet()
            } else {
                networkGeneration.incrementAndGet()
            }
            val cancelled = activeProducts.filterValues { revoke || it == Lifetime.NETWORK }.keys.toList()
            activeProducts.keys.removeAll(cancelled.toSet())
            val pendingResolves = inflightResolves.values.toList()
            resolveCache.clear()
            inflightResolves.clear()
            suppressions.clear()
            val pendingDemands: List<CompletableDeferred<Pair<DemandLease, ResolveComputerRouteResponse>>>
            val pendingSessions: List<CompletableDeferred<ActiveRouteSession?>>
            if (revoke) {
                pendingDemands = inflightDemands.values.map { it.deferred }
                pendingSessions = inflightSessions.values.toList()
                inflightDemands.clear()
                inflightSessions.clear()
                sessions.clear()
            } else {
                pendingDemands = emptyList()
                val directSessionKeys = inflightSessions.keys.filter { it.routeKind == RouteKind.DIRECT }
                pendingSessions = directSessionKeys.mapNotNull { inflightSessions.remove(it) }
                val nowSecs = config.clock.nowEpochSecs()
                sessions.entries.removeIf { (key, entry) ->
                    key.routeKind == RouteKind.DIRECT || entry.expiresAt <= nowSecs
                }
            }
            ResetSnapshot(cancelled, pendingResolves, pendingDemands, pendingSessions)
        }
        snapshot.resolves.forEach { it.completeExceptionally(failure) }
        snapshot.demands.forEach { it.completeExceptionally(failure) }
        snapshot.sessions.forEach { it.completeExceptionally(failure) }
        snapshot.jobs.forEach { it.cancel() }
        alternate.cancelAndEvict(if (revoke) null else RouteKind.DIRECT)
    }

    private fun shouldEvictSession(kind: RouteFailureKind): Boolean = when (kind.failureClass) {
        RouteFailureClass.TRUST_FAILURE,
        RouteFailureClass.AUTHORIZATION_FAILURE,
        RouteFailureClass.REACHABILITY -> true
        RouteFailureClass.PLATFORM_RESTRICTION -> false
        RouteFailureClass.POLICY_OR_CONTRACT_FAILURE -> kind == RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR
    }

    private fun handleSessionFailure(session: ActiveRouteSession, kind: RouteFailureKind) {
        if (shouldEvictSession(kind)) {
            evictSession(session.key)
            alternate.evictOrigin(session.origin, session.routeKind)
        }
        if (session.routeKind == RouteKind.DIRECT && kind.permitsReachabilitySuppression) {
            recordSuppression(session.routeId, session.key.bindingRevision, session.networkGen)
        }
    }

    private fun checkScope(expectedGen: Long) {
        if (revoked.get() || scopeGeneration.get() != expectedGen) {
            throw TalosRouteException(RouteFailureKind.ACCESS_REVOKED)
        }
    }

    private fun checkActive(expectedGen: Long, kind: RouteKind, expectedNetGen: Long) {
        checkScope(expectedGen)
        if (kind == RouteKind.DIRECT && networkGeneration.get() != expectedNetGen) {
            throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, kind)
        }
    }

    private fun nativeHeaders(negotiatedFallback: Boolean): Map<String, String> =
        if (negotiatedFallback) {
            mapOf(
                "x-talos-route-fallback" to "lan-miss",
                "x-talos-device-key" to config.deviceKeyId,
            )
        } else {
            emptyMap()
        }

    private suspend fun signRequestProof(
        session: ActiveRouteSession,
        operation: RouteOperation,
        sessionId: String,
        exactRequestPath: String,
    ): String = config.requestDeviceProofSigner.signRequest(
        RequestProofContext(
            routeSessionId = session.routeSessionId,
            deviceKeyId = config.deviceKeyId,
            computerId = nodeId,
            routeId = session.routeId,
            routeKind = session.routeKind,
            origin = session.origin,
            requestPath = exactRequestPath,
            operation = operation,
            targetSessionId = sessionId,
        ),
    )

    private suspend fun executeOnAlternateWithDirectRetry(
        session: ActiveRouteSession,
        operation: RouteOperation,
        sessionId: String,
        path: String,
        query: Map<String, String?>,
        gen: Long,
    ): JsonObject {
        return try {
            alternateJsonGet(session, operation, sessionId, path, query, gen)
        } catch (e: TalosRouteException) {
            if (session.routeKind == RouteKind.DIRECT &&
                networkGeneration.get() == session.networkGen &&
                e.failureKind.permitsVerifiedPreDispatchFallback
            ) {
                checkScope(gen)
                val fallback = selectRoute(operation, sessionId, gen, skipDirect = true)
                checkScope(gen)
                when (fallback) {
                    is SelectedRoute.Native -> nativeRead(fallback, operation, sessionId, path, query).also {
                        checkScope(gen)
                    }
                    is SelectedRoute.Alternate -> alternateJsonGet(fallback.session, operation, sessionId, path, query, gen)
                }
            } else {
                throw e
            }
        }
    }

    private suspend fun alternateJsonGet(
        session: ActiveRouteSession,
        operation: RouteOperation,
        sessionId: String,
        path: String,
        query: Map<String, String?>,
        gen: Long,
    ): JsonObject = try {
        alternate.getSessionJson(
            origin = session.origin,
            kind = session.routeKind,
            sessionToken = session.sessionToken,
            path = path,
            query = query,
            signProof = { exactPath -> signRequestProof(session, operation, sessionId, exactPath) },
            checkActive = { checkActive(gen, session.routeKind, session.networkGen) },
        )
    } catch (e: TalosRouteException) {
        handleSessionFailure(session, e.failureKind)
        throw e
    }

    private suspend fun selectRoute(
        operation: RouteOperation,
        sessionId: String,
        gen: Long,
        skipDirect: Boolean,
    ): SelectedRoute {
        val mode = mode(gen)
        if (mode is NegotiatedRouteMode.LegacyNative) return SelectedRoute.Native(negotiatedFallback = false)
        if (mode !is NegotiatedRouteMode.RouteAware) {
            throw TalosRouteException(RouteFailureKind.UPGRADE_REQUIRED)
        }

        val netGen = networkGeneration.get()
        if (!skipDirect && mode.lanDirectVersion != null && automaticDevice == null) {
            findWarmSession(sessionId, operation, RouteKind.DIRECT, gen, netGen)?.let {
                return SelectedRoute.Alternate(it)
            }
        }

        val resolved = resolveCoalesced(
            sessionId = sessionId,
            operations = listOf(operation),
            lanDirectVersion = if (!skipDirect) mode.lanDirectVersion else null,
            gen = gen,
            netGen = netGen,
        )
        checkScope(gen)
        if (resolved.publicForwarder.provider != mode.publicForwarder) {
            throw TalosRouteException(RouteFailureKind.CONFLICTING_ROUTE_MODE)
        }

        val direct = resolved.direct
        if (!skipDirect && mode.lanDirectVersion != null && direct != null && operation in direct.capabilities) {
            tryEstablishDirect(resolved, direct, sessionId, operation, gen, netGen)?.let {
                return SelectedRoute.Alternate(it)
            }
        }

        checkScope(gen)
        return when (mode.publicForwarder) {
            PublicForwarderKind.NATIVE -> {
                if (resolved.publicForwarder.readiness == RouteReadiness.UNAVAILABLE) {
                    throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.NATIVE)
                }
                SelectedRoute.Native(negotiatedFallback = true)
            }
            PublicForwarderKind.CLOUDFLARE -> establishTunnel(resolved, sessionId, operation, gen, netGen)
        }
    }

    private suspend fun tryEstablishDirect(
        resolved: ResolveComputerRouteResponse,
        direct: RouteEndpointDescriptor,
        sessionId: String,
        operation: RouteOperation,
        gen: Long,
        netGen: Long,
    ): ActiveRouteSession? {
        val origin = direct.origin ?: throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, RouteKind.DIRECT)
        val keyRef = direct.hostKeyRef ?: throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, RouteKind.DIRECT)
        val sessionKey = SessionKey(
            config.deviceKeyId, sessionId, operation, direct.routeId, RouteKind.DIRECT, origin,
            resolved.deploymentRevision, direct.revision, direct.hostIncarnation, resolved.authorityEpoch, keyRef, netGen,
        )
        findExactWarmSession(sessionKey, gen)?.let { return it }
        if (isSuppressed(direct.routeId, direct.revision, netGen)) return null

        when (config.lanAccessChecker.check(origin, nodeId)) {
            LanAccessDecision.ALLOWED -> Unit
            LanAccessDecision.OS_PERMISSION_DENIED,
            LanAccessDecision.PLATFORM_VERIFICATION_UNAVAILABLE -> return null
            LanAccessDecision.NO_LOCAL_ROUTE -> {
                recordSuppression(direct.routeId, direct.revision, netGen)
                return null
            }
        }
        checkScope(gen)

        while (true) {
            currentCoroutineContext().ensureActive()
            checkActive(gen, RouteKind.DIRECT, netGen)
            findExactWarmSession(sessionKey, gen)?.let { return it }
            if (isSuppressed(direct.routeId, direct.revision, netGen)) return null

            val (existingSession, ownedSession) = coalesce(inflightSessions, sessionKey)
            if (existingSession != null) {
                return try {
                    existingSession.await()?.also {
                        checkActive(gen, RouteKind.DIRECT, netGen)
                    }
                } catch (_: CoalescedOwnerCancelledException) {
                    currentCoroutineContext().ensureActive()
                    continue
                }
            }
            val deferredSession = ownedSession!!
            try {
                val observedStatus = AtomicReference<Int?>(null)
                val observedErrorBody = BoundedErrorBody()
                val challenge = try {
                    withTimeoutOrNull(config.coldProbeBudgetMs) {
                        sendChallenge(
                            resolved, direct, origin, keyRef, gen, netGen,
                            observedStatus = observedStatus,
                            observedErrorBody = observedErrorBody,
                        )
                    }
                } catch (e: TalosRouteException) {
                    if (!e.failureKind.permitsPublicFallback || networkGeneration.get() != netGen) throw e
                    if (e.failureKind.permitsReachabilitySuppression) {
                        recordSuppression(direct.routeId, direct.revision, netGen)
                    }
                    synchronized(this) {
                        if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                    }
                    deferredSession.complete(null)
                    return null
                }
                if (challenge == null) {
                    checkActive(gen, RouteKind.DIRECT, netGen)
                    val status = observedStatus.get()
                    if (status != null) {
                        if (status in 200..299) {
                            throw TalosRouteException(RouteFailureKind.AMBIGUOUS_PLATFORM_ERROR, RouteKind.DIRECT)
                        }
                        throw mapAlternateHttpStatus(status, observedErrorBody.extractErrorCode(), RouteKind.DIRECT)
                    }
                    recordSuppression(direct.routeId, direct.revision, netGen)
                    synchronized(this) {
                        if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                    }
                    deferredSession.complete(null)
                    return null
                }

                checkActive(gen, RouteKind.DIRECT, netGen)
                val established = exchangeGrantAndCreateSession(
                    resolved, direct, challenge, sessionId, operation, sessionKey, gen, netGen,
                )
                synchronized(this) {
                    if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                }
                deferredSession.complete(established)
                return established
            } catch (e: CancellationException) {
                synchronized(this) {
                    if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                }
                deferredSession.completeExceptionally(CoalescedOwnerCancelledException())
                throw e
            } catch (t: Throwable) {
                synchronized(this) {
                    if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                }
                deferredSession.completeExceptionally(t)
                throw t
            } finally {
                synchronized(this) {
                    if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                }
            }
        }
    }

    private suspend fun establishTunnel(
        initialResolved: ResolveComputerRouteResponse,
        sessionId: String,
        operation: RouteOperation,
        gen: Long,
        netGen: Long,
    ): SelectedRoute.Alternate {
        val deadlineMonoMs = config.clock.monotonicMs() + config.operationDeadlineMs
        var resolved = initialResolved
        var reopenAttempted = false

        while (true) {
            var pub = resolved.publicForwarder
            var acquiredDemand: DemandLease? = null
            var drainConflict: TalosRouteException? = null
            try {
                if (pub.readiness == RouteReadiness.WAKEABLE ||
                    pub.readiness == RouteReadiness.STARTING ||
                    pub.readiness == RouteReadiness.DRAINING
                ) {
                    val (lease, readyResolved) = activateTunnelDemand(
                        sessionId, listOf(operation), gen, netGen, deadlineMonoMs,
                    )
                    acquiredDemand = lease
                    resolved = readyResolved
                    pub = resolved.publicForwarder
                }
                checkActive(gen, RouteKind.TUNNEL, netGen)
                val descriptor = pub.descriptor
                if (pub.readiness != RouteReadiness.READY || descriptor == null || descriptor.kind != RouteKind.TUNNEL) {
                    throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.TUNNEL)
                }
                if (operation !in descriptor.capabilities) {
                    throw TalosRouteException(RouteFailureKind.OPERATION_NOT_ALLOWED, RouteKind.TUNNEL)
                }
                val origin = descriptor.origin
                    ?: throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, RouteKind.TUNNEL)
                val keyRef = descriptor.hostKeyRef
                    ?: throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, RouteKind.TUNNEL)

                val sessionKey = SessionKey(
                    config.deviceKeyId, sessionId, operation, descriptor.routeId, RouteKind.TUNNEL, origin,
                    resolved.deploymentRevision, descriptor.revision, descriptor.hostIncarnation, resolved.authorityEpoch, keyRef, 0L,
                )
                var session: ActiveRouteSession? = null
                while (session == null) {
                    currentCoroutineContext().ensureActive()
                    checkActive(gen, RouteKind.TUNNEL, netGen)
                    findExactWarmSession(sessionKey, gen)?.let { return SelectedRoute.Alternate(it) }

                    val (existingSession, ownedSession) = coalesce(inflightSessions, sessionKey)
                    if (existingSession != null) {
                        session = try {
                            (existingSession.await()
                                ?: throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.TUNNEL))
                                .also { checkActive(gen, RouteKind.TUNNEL, netGen) }
                        } catch (_: CoalescedOwnerCancelledException) {
                            currentCoroutineContext().ensureActive()
                            continue
                        }
                    } else {
                        val deferredSession = ownedSession!!
                        session = try {
                            val challenge = sendChallenge(resolved, descriptor, origin, keyRef, gen, netGen)
                            checkActive(gen, RouteKind.TUNNEL, netGen)
                            val established = exchangeGrantAndCreateSession(
                                resolved, descriptor, challenge, sessionId, operation, sessionKey, gen, netGen,
                            )
                            synchronized(this) {
                                if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                            }
                            deferredSession.complete(established)
                            established
                        } catch (e: CancellationException) {
                            synchronized(this) {
                                if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                            }
                            deferredSession.completeExceptionally(CoalescedOwnerCancelledException())
                            throw e
                        } catch (t: Throwable) {
                            synchronized(this) {
                                if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                            }
                            deferredSession.completeExceptionally(t)
                            throw t
                        } finally {
                            synchronized(this) {
                                if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
                            }
                        }
                    }
                }
                return SelectedRoute.Alternate(session)
            } catch (e: TalosRouteException) {
                if (e.routeDraining && e.failureKind == RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED && !reopenAttempted) {
                    drainConflict = e
                } else {
                    throw e
                }
            } finally {
                acquiredDemand?.let { releaseDemandLease(it) }
            }

            val conflict = drainConflict ?: break
            reopenAttempted = true
            checkScope(gen)
            invalidateTunnelCaches(sessionId)
            val remainingMs = deadlineMonoMs - config.clock.monotonicMs()
            if (remainingMs <= 0L) {
                throw TalosRouteException(RouteFailureKind.REACHABILITY_TIMEOUT, RouteKind.TUNNEL)
            }
            val retryAfterMs = conflict.retryAfterMs
            if (retryAfterMs != null && retryAfterMs > 0L) {
                delay(minOf(retryAfterMs, 2_000L, remainingMs))
                checkScope(gen)
            }
            val fresh = fetchResolve(sessionId, listOf(operation), lanDirectVersion = null, gen = gen)
            if (fresh.publicForwarder.provider != PublicForwarderKind.CLOUDFLARE) {
                throw TalosRouteException(RouteFailureKind.CONFLICTING_ROUTE_MODE, RouteKind.TUNNEL)
            }
            resolved = fresh
        }
        throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.TUNNEL)
    }

    private fun invalidateTunnelCaches(sessionId: String) {
        synchronized(this) {
            resolveCache.keys.removeAll { it.targetSessionId == sessionId }
            sessions.keys.removeAll { it.routeKind == RouteKind.TUNNEL && it.targetSessionId == sessionId }
        }
    }

    private suspend fun demand(path: String, gen: Long, body: JsonObject? = null): JsonObject {
        val signer = config.nativeDeviceSigner ?: throw TalosRouteException(RouteFailureKind.UNAUTHENTICATED)
        return controlTransport.account().demand(path, body, config.deviceKeyId) { binding ->
            val proof = signer.signNative(nodeId, config.deviceKeyId, binding)
            checkScope(gen)
            proof
        }
    }

    private suspend fun releaseDemand(demandId: String, expectedGen: Long) {
        withContext(NonCancellable) {
            if (revoked.get() || scopeGeneration.get() != expectedGen) return@withContext
            runCatching {
                demand(
                    path = "v1/computers/${controlTransport.segment(nodeId)}/demand/${controlTransport.segment(demandId)}",
                    gen = expectedGen,
                )
            }
        }
    }

    private suspend fun releaseDemandLease(lease: DemandLease) {
        val shouldRelease = synchronized(this) {
            lease.holders -= 1
            if (lease.holders <= 0 && !lease.released) {
                lease.released = true
                true
            } else {
                false
            }
        }
        if (shouldRelease) releaseDemand(lease.demandId, lease.gen)
    }

    private suspend fun activateTunnelDemand(
        sessionId: String,
        operations: List<RouteOperation>,
        gen: Long,
        netGen: Long,
        deadlineMonoMs: Long,
    ): Pair<DemandLease, ResolveComputerRouteResponse> {
        val canonicalOps = operations.distinct().sortedBy { it.name }
        val key = ResolveKey(config.deviceKeyId, sessionId, canonicalOps, lanDirectVersion = null, 0L, gen)
        while (true) {
            currentCoroutineContext().ensureActive()
            checkActive(gen, RouteKind.TUNNEL, netGen)
            val (existing, owned) = synchronized(this) {
                checkActive(gen, RouteKind.TUNNEL, netGen)
                val current = inflightDemands[key]
                if (current != null) {
                    current.waiters += 1
                    current to null
                } else {
                    val created = InflightDemand()
                    inflightDemands[key] = created
                    null to created
                }
            }
            if (existing != null) {
                val result = try {
                    existing.deferred.await()
                } catch (_: CoalescedOwnerCancelledException) {
                    currentCoroutineContext().ensureActive()
                    checkActive(gen, RouteKind.TUNNEL, netGen)
                    continue
                } catch (t: Throwable) {
                    val completedLease = synchronized(this) {
                        val lease = existing.lease
                        if (lease == null) existing.waiters -= 1
                        lease
                    }
                    if (completedLease != null) releaseDemandLease(completedLease)
                    throw t
                }
                try {
                    currentCoroutineContext().ensureActive()
                    checkActive(gen, RouteKind.TUNNEL, netGen)
                } catch (t: Throwable) {
                    releaseDemandLease(result.first)
                    throw t
                }
                return result
            }

            val entry = owned!!
            var demandId: String? = null
            try {
                val req = AcquireRouteDemandRequest(config.nonceGenerator(), config.deviceKeyId, sessionId, canonicalOps)
                val body = wire.parseToJsonElement(wire.encodeToString(req)) as JsonObject
                val ack = try {
                    demand("v1/computers/${controlTransport.segment(nodeId)}/demand", gen, body)
                        .read<AcquireRouteDemandResponse>()
                } catch (e: TalosException) {
                    throw mapControlException(e, RouteKind.TUNNEL)
                }
                if (ack.demandId.isBlank() || ack.computerId != nodeId) {
                    throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, RouteKind.TUNNEL)
                }
                demandId = ack.demandId
                checkActive(gen, RouteKind.TUNNEL, netGen)

                var pollDelayMs = ack.retryAfterMs.coerceIn(10L, 1000L)
                repeat(20) { attempt ->
                    checkActive(gen, RouteKind.TUNNEL, netGen)
                    val remainingMs = deadlineMonoMs - config.clock.monotonicMs()
                    if (remainingMs <= 0L || config.clock.nowEpochSecs() >= ack.expiresAt) {
                        throw TalosRouteException(RouteFailureKind.REACHABILITY_TIMEOUT, RouteKind.TUNNEL)
                    }
                    if (attempt > 0 || ack.readiness != RouteReadiness.READY) {
                        delay(minOf(pollDelayMs, remainingMs))
                    }
                    checkActive(gen, RouteKind.TUNNEL, netGen)
                    val resolved = fetchResolve(sessionId, canonicalOps, lanDirectVersion = null, gen = gen)
                    when (resolved.publicForwarder.readiness) {
                        RouteReadiness.READY -> {
                            checkActive(gen, RouteKind.TUNNEL, netGen)
                            cacheResolve(key.copy(networkGen = networkGeneration.get()), resolved)
                            val lease = synchronized(this) {
                                if (inflightDemands[key] === entry) inflightDemands.remove(key)
                                val created = DemandLease(demandId!!, gen, holders = entry.waiters.coerceAtLeast(1))
                                entry.lease = created
                                created
                            }
                            entry.deferred.complete(lease to resolved)
                            return lease to resolved
                        }
                        RouteReadiness.WAKEABLE, RouteReadiness.STARTING, RouteReadiness.DRAINING ->
                            pollDelayMs = (pollDelayMs * 2).coerceAtMost(2000L)
                        RouteReadiness.UNAVAILABLE ->
                            throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.TUNNEL)
                    }
                }
                throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.TUNNEL)
            } catch (e: CancellationException) {
                synchronized(this) { if (inflightDemands[key] === entry) inflightDemands.remove(key) }
                entry.deferred.completeExceptionally(CoalescedOwnerCancelledException())
                demandId?.let { releaseDemand(it, gen) }
                throw e
            } catch (t: Throwable) {
                synchronized(this) { if (inflightDemands[key] === entry) inflightDemands.remove(key) }
                entry.deferred.completeExceptionally(t)
                demandId?.let { releaseDemand(it, gen) }
                throw t
            } finally {
                synchronized(this) { if (inflightDemands[key] === entry) inflightDemands.remove(key) }
            }
        }
    }

    private suspend fun resolveCoalesced(
        sessionId: String,
        operations: List<RouteOperation>,
        lanDirectVersion: Int?,
        gen: Long,
        netGen: Long,
    ): ResolveComputerRouteResponse {
        val canonicalOps = operations.distinct().sortedBy { it.name }
        val key = ResolveKey(config.deviceKeyId, sessionId, canonicalOps, lanDirectVersion, netGen, gen)
        while (true) {
            currentCoroutineContext().ensureActive()
            checkScope(gen)
            if (networkGeneration.get() != netGen) {
                throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH)
            }
            val nowMono = config.clock.monotonicMs()
            val nowSecs = config.clock.nowEpochSecs()
            val (existing, owned) = synchronized(this) {
                pruneResolvesLocked(nowMono, nowSecs)
                val cached = resolveCache[key]
                if (cached != null) {
                    cached.lastAccess = ++cacheTick
                    return cached.response
                }
                coalesceLocked(inflightResolves, key)
            }
            if (existing != null) {
                return try {
                    existing.await().also {
                        checkScope(gen)
                        if (networkGeneration.get() != netGen) {
                            throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH)
                        }
                    }
                } catch (_: CoalescedOwnerCancelledException) {
                    currentCoroutineContext().ensureActive()
                    continue
                }
            }
            val deferred = owned!!
            try {
                val resolved = fetchResolve(sessionId, canonicalOps, lanDirectVersion, gen)
                if (networkGeneration.get() != netGen) {
                    throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH)
                }
                cacheResolve(key, resolved)
                synchronized(this) { if (inflightResolves[key] === deferred) inflightResolves.remove(key) }
                deferred.complete(resolved)
                return resolved
            } catch (e: CancellationException) {
                synchronized(this) { if (inflightResolves[key] === deferred) inflightResolves.remove(key) }
                deferred.completeExceptionally(CoalescedOwnerCancelledException())
                throw e
            } catch (t: Throwable) {
                synchronized(this) { if (inflightResolves[key] === deferred) inflightResolves.remove(key) }
                deferred.completeExceptionally(t)
                throw t
            } finally {
                synchronized(this) { if (inflightResolves[key] === deferred) inflightResolves.remove(key) }
            }
        }
    }

    private fun cacheResolve(key: ResolveKey, resolved: ResolveComputerRouteResponse) {
        val nowSecs = config.clock.nowEpochSecs()
        val remainingSecs = (resolved.expiresAt - nowSecs).coerceIn(0L, config.descriptorCacheMaxSecs)
        if (remainingSecs > 0L) {
            val nowMono = config.clock.monotonicMs()
            val expiresMono = nowMono + remainingSecs * 1000L
            synchronized(this) {
                if (scopeGeneration.get() == key.scopeGen && networkGeneration.get() == key.networkGen) {
                    resolveCache[key] = CachedResolve(resolved, expiresMono, ++cacheTick)
                    pruneResolvesLocked(nowMono, nowSecs)
                }
            }
        }
    }

    private suspend fun fetchResolve(
        sessionId: String,
        operations: List<RouteOperation>,
        lanDirectVersion: Int?,
        gen: Long,
    ): ResolveComputerRouteResponse {
        val req = ResolveComputerRouteRequest(sessionId, operations, lanDirectVersion, config.deviceKeyId)
        val body = wire.parseToJsonElement(wire.encodeToString(req)) as JsonObject
        val response = try {
            controlTransport.account()
                .resolveComputer(nodeId, body, automaticSigner)
                .read<ResolveComputerRouteResponse>()
        } catch (e: TalosException) {
            throw mapControlException(e, null)
        }
        checkScope(gen)
        response.validate(nodeId, config.allowLoopbackOriginForTesting)
        if (automaticDevice != null && response.expiresAt <= config.clock.nowEpochSecs()) {
            throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY)
        }
        return response
    }

    private suspend fun sendChallenge(
        resolved: ResolveComputerRouteResponse,
        descriptor: RouteEndpointDescriptor,
        origin: String,
        hostKeyRef: String,
        gen: Long,
        netGen: Long,
        observedStatus: AtomicReference<Int?>? = null,
        observedErrorBody: BoundedErrorBody? = null,
    ): RouteSessionChallengeResponse {
        val verifier = automaticSigner?.resolveVerifier(resolved.hostVerificationKey, hostKeyRef, origin, descriptor.kind)
        if (verifier == null && config.trustedOrigin?.invoke(nodeId, origin, hostKeyRef, descriptor.kind) == false) {
            throw TalosRouteException(RouteFailureKind.ORIGIN_OR_PEER_MISMATCH, descriptor.kind)
        }
        val nonce = config.nonceGenerator()
        val req = RouteSessionChallengeRequest(
            nonce, origin, nodeId, descriptor.hostIncarnation, descriptor.routeId, descriptor.revision,
        )
        val raw = alternate.postUnauthenticated(
            origin, descriptor.kind, "v1/route-sessions/challenge", wire.encodeToString(req),
            checkActive = { checkActive(gen, descriptor.kind, netGen) },
            observedStatus = observedStatus,
            observedErrorBody = observedErrorBody,
        )
        val challenge = try {
            raw.read<RouteSessionChallengeResponse>()
        } catch (_: TalosException) {
            throw TalosRouteException(RouteFailureKind.HOST_PROOF_INVALID, descriptor.kind)
        }
        if (challenge.challengeId.isBlank() ||
            challenge.clientNonce != nonce ||
            challenge.computerId != nodeId ||
            challenge.hostIncarnation != descriptor.hostIncarnation ||
            challenge.routeId != descriptor.routeId ||
            challenge.bindingRevision != descriptor.revision ||
            challenge.hostKeyRef != hostKeyRef ||
            challenge.expiresAt <= config.clock.nowEpochSecs()
        ) {
            throw TalosRouteException(RouteFailureKind.HOST_PROOF_INVALID, descriptor.kind)
        }
        val verified = runCatching {
            (verifier ?: config.hostProofVerifier).verify(challenge, origin, hostKeyRef, descriptor.kind)
        }.getOrDefault(false)
        if (!verified) throw TalosRouteException(RouteFailureKind.HOST_PROOF_INVALID, descriptor.kind)
        return challenge
    }

    private suspend fun exchangeGrantAndCreateSession(
        resolved: ResolveComputerRouteResponse,
        descriptor: RouteEndpointDescriptor,
        challenge: RouteSessionChallengeResponse,
        sessionId: String,
        operation: RouteOperation,
        sessionKey: SessionKey,
        gen: Long,
        netGen: Long,
    ): ActiveRouteSession {
        val origin = descriptor.origin
            ?: throw TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, descriptor.kind)
        val requestedOps = listOf(operation)
        val grantReq = IssueRouteGrantRequest(
            descriptor.routeId, descriptor.kind, origin, descriptor.hostIncarnation,
            resolved.authorityEpoch, descriptor.revision, resolved.deploymentRevision,
            config.deviceKeyId, sessionId, requestedOps,
        )
        val grantBody = wire.parseToJsonElement(wire.encodeToString(grantReq)) as JsonObject
        val grant = try {
            controlTransport.account()
                .postGrant(
                    path = "v1/computers/${controlTransport.segment(nodeId)}/grants",
                    body = grantBody,
                    detectRouteDraining = descriptor.kind == RouteKind.TUNNEL,
                )
                .read<IssueRouteGrantResponse>()
        } catch (e: TalosException) {
            throw mapControlException(e, descriptor.kind)
        }
        checkScope(gen)
        if (descriptor.kind == RouteKind.DIRECT && networkGeneration.get() != netGen) {
            throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, descriptor.kind)
        }
        val nowSecs = config.clock.nowEpochSecs()
        if (grant.grantToken.isBlank() || grant.grantId.isBlank() ||
            grant.issuedAt <= 0 || grant.expiresAt <= grant.issuedAt ||
            grant.routeId != descriptor.routeId ||
            grant.routeKind != descriptor.kind ||
            grant.authorityEpoch != resolved.authorityEpoch ||
            grant.expiresAt <= nowSecs ||
            grant.expiresAt - grant.issuedAt > MAX_ROUTE_GRANT_TTL_SECS
        ) {
            throw TalosRouteException(RouteFailureKind.GRANT_INVALID_OR_CONSUMED, descriptor.kind)
        }

        val deviceProof = config.deviceProofSigner.sign(
            SessionCreateProofContext(
                challengeId = challenge.challengeId,
                clientNonce = challenge.clientNonce,
                computerId = nodeId,
                hostIncarnation = descriptor.hostIncarnation,
                routeId = descriptor.routeId,
                routeKind = descriptor.kind,
                origin = origin,
                bindingRevision = descriptor.revision,
                deviceKeyId = config.deviceKeyId,
                grantToken = grant.grantToken,
                targetSessionId = sessionId,
                requestedOperations = requestedOps,
            ),
        )
        checkActive(gen, descriptor.kind, netGen)
        if (!deviceProof.headerSafe()) throw TalosRouteException(RouteFailureKind.HOST_PROOF_INVALID, descriptor.kind)

        val createReq = CreateRouteSessionRequest(challenge.challengeId, grant.grantToken, config.deviceKeyId, deviceProof)
        val sessionResp = alternate.postUnauthenticated(
            origin, descriptor.kind, "v1/route-sessions", wire.encodeToString(createReq),
            checkActive = { checkActive(gen, descriptor.kind, netGen) },
        ).read<CreateRouteSessionResponse>()
        checkActive(gen, descriptor.kind, netGen)

        val postNow = config.clock.nowEpochSecs()
        if (sessionResp.routeSessionId.isBlank() ||
            sessionResp.decisionId.isBlank() ||
            !sessionResp.sessionToken.headerSafe() ||
            sessionResp.routeId != descriptor.routeId ||
            sessionResp.routeKind != descriptor.kind ||
            sessionResp.allowedOperations != requestedOps ||
            sessionResp.expiresAt <= postNow ||
            sessionResp.expiresAt - postNow > MAX_ROUTE_SESSION_TTL_SECS
        ) {
            throw TalosRouteException(RouteFailureKind.GRANT_INVALID_OR_CONSUMED, descriptor.kind)
        }

        val active = ActiveRouteSession(
            sessionResp.routeSessionId, sessionResp.sessionToken, sessionResp.routeId, sessionResp.routeKind,
            origin, sessionResp.allowedOperations.toSet(), sessionResp.expiresAt, gen, sessionKey.networkGen, sessionKey,
        )
        synchronized(this) {
            if (scopeGeneration.get() == gen &&
                (descriptor.kind != RouteKind.DIRECT || networkGeneration.get() == netGen)
            ) {
                active.lastAccess = ++cacheTick
                sessions[sessionKey] = active
                pruneSessionsLocked(postNow)
            }
        }
        return active
    }

    private fun <K, V> coalesce(
        map: HashMap<K, CompletableDeferred<V>>,
        key: K,
    ): Pair<CompletableDeferred<V>?, CompletableDeferred<V>?> = synchronized(this) { coalesceLocked(map, key) }

    private fun <K, V> coalesceLocked(
        map: HashMap<K, CompletableDeferred<V>>,
        key: K,
    ): Pair<CompletableDeferred<V>?, CompletableDeferred<V>?> {
        val existing = map[key]
        if (existing != null) return existing to null
        val created = CompletableDeferred<V>()
        map[key] = created
        return null to created
    }

    private fun mapControlException(e: TalosException, kind: RouteKind?): TalosRouteException {
        if (e is TalosRouteException) return e
        return when {
            e.code == "accessRevoked" -> TalosRouteException(RouteFailureKind.ACCESS_REVOKED, kind, e.code)
            e.reason == TalosException.Reason.UNAUTHORIZED -> TalosRouteException(
                RouteFailureKind.UNAUTHENTICATED,
                kind,
                e.code,
                reason = TalosException.Reason.UNAUTHORIZED,
            )
            e.reason == TalosException.Reason.FORBIDDEN -> TalosRouteException(RouteFailureKind.ACCESS_DENIED, kind, e.code)
            e.reason == TalosException.Reason.UNAVAILABLE -> TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, kind, e.code)
            e.reason == TalosException.Reason.NETWORK -> TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, kind, e.code)
            else -> TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, kind, e.code)
        }
    }

    private fun findWarmSession(
        sessionId: String,
        operation: RouteOperation,
        kind: RouteKind,
        gen: Long,
        netGen: Long,
    ): ActiveRouteSession? {
        val nowSecs = config.clock.nowEpochSecs()
        synchronized(this) {
            pruneSessionsLocked(nowSecs)
            val found = sessions.values.firstOrNull {
                it.routeKind == kind &&
                    it.key.targetSessionId == sessionId &&
                    it.key.deviceKeyId == config.deviceKeyId &&
                    operation in it.allowedOperations &&
                    it.scopeGen == gen &&
                    it.networkGen == netGen &&
                    it.expiresAt > nowSecs
            }
            if (found != null) found.lastAccess = ++cacheTick
            return found
        }
    }

    private fun findExactWarmSession(key: SessionKey, gen: Long): ActiveRouteSession? {
        val nowSecs = config.clock.nowEpochSecs()
        synchronized(this) {
            pruneSessionsLocked(nowSecs)
            val found = sessions[key] ?: return null
            if (found.scopeGen == gen &&
                (found.routeKind != RouteKind.DIRECT || found.networkGen == key.networkGen) &&
                found.expiresAt > nowSecs
            ) {
                found.lastAccess = ++cacheTick
                return found
            }
            sessions.remove(key)
            return null
        }
    }

    private fun evictSession(key: SessionKey) {
        synchronized(this) { sessions.remove(key) }
    }

    private fun isSuppressed(routeId: String, revision: Long, netGen: Long): Boolean {
        val key = SuppressionKey(routeId, revision, netGen)
        val nowMono = config.clock.monotonicMs()
        synchronized(this) {
            pruneSuppressionsLocked(nowMono)
            val entry = suppressions[key] ?: return false
            entry.lastAccess = ++cacheTick
            return true
        }
    }

    private fun recordSuppression(routeId: String, revision: Long, netGen: Long) {
        val key = SuppressionKey(routeId, revision, netGen)
        val nowMono = config.clock.monotonicMs()
        val until = nowMono + config.reachabilitySuppressionMs
        synchronized(this) {
            if (networkGeneration.get() == netGen) {
                suppressions[key] = CachedSuppression(until, ++cacheTick)
                pruneSuppressionsLocked(nowMono)
            }
        }
    }

    private fun pruneResolvesLocked(nowMono: Long, nowSecs: Long) {
        val curScope = scopeGeneration.get()
        val curNet = networkGeneration.get()
        resolveCache.entries.removeIf { (key, entry) ->
            entry.expiresMonoMs <= nowMono ||
                entry.response.expiresAt <= nowSecs ||
                key.scopeGen != curScope ||
                key.networkGen != curNet
        }
        while (resolveCache.size > maxCacheEntries) {
            val victim = resolveCache.entries.minWithOrNull(
                compareBy<Map.Entry<ResolveKey, CachedResolve>> { it.value.lastAccess }
                    .thenBy { it.value.expiresMonoMs },
            )?.key ?: break
            resolveCache.remove(victim)
        }
    }

    private fun pruneSessionsLocked(nowSecs: Long) {
        val curScope = scopeGeneration.get()
        val curNet = networkGeneration.get()
        sessions.entries.removeIf { (_, entry) ->
            entry.expiresAt <= nowSecs ||
                entry.scopeGen != curScope ||
                (entry.routeKind == RouteKind.DIRECT && entry.networkGen != curNet)
        }
        while (sessions.size > maxCacheEntries) {
            val victim = sessions.entries.minWithOrNull(
                compareBy<Map.Entry<SessionKey, ActiveRouteSession>> { it.value.lastAccess }
                    .thenBy { it.value.expiresAt },
            )?.key ?: break
            sessions.remove(victim)
        }
    }

    private fun pruneSuppressionsLocked(nowMono: Long) {
        val curNet = networkGeneration.get()
        suppressions.entries.removeIf { (key, entry) ->
            entry.untilMonoMs <= nowMono || key.networkGen != curNet
        }
        while (suppressions.size > maxCacheEntries) {
            val victim = suppressions.entries.minWithOrNull(
                compareBy<Map.Entry<SuppressionKey, CachedSuppression>> { it.value.lastAccess }
                    .thenBy { it.value.untilMonoMs },
            )?.key ?: break
            suppressions.remove(victim)
        }
    }
}

package love.talos.sdk

import love.talos.sdk.generated.GatewayOperation
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Job
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.Request
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.JsonObject
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

internal class ComputerConnectionManager(
    private val controlTransport: Transport,
    private val nativeTransport: Transport,
    private val nodeId: String,
    internal val tokenFingerprint: String,
    suppliedConfig: ComputerRoutesConfig?,
    private val automaticDevice: (() -> ComputerRoutesConfig)?,
    private val modeProvider: suspend () -> NegotiatedRouteMode,
) {
    private val revoked = AtomicBoolean(false)
    private val scopeGeneration = AtomicLong(1L)
    private val networkGeneration = AtomicLong(1L)
    private val settings = lazy {
        suppliedConfig ?: try {
            requireNotNull(automaticDevice).invoke()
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
        val networkGen: Long,
        val scopeGen: Long,
    )

    private data class CachedResolve(
        val response: ResolveComputerRouteResponse,
        val expiresMonoMs: Long,
    )

    private data class SuppressionKey(
        val routeId: String,
        val revision: Long,
        val networkGen: Long,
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
    )

    private sealed interface SelectedRoute {
        data class Native(val negotiatedFallback: Boolean) : SelectedRoute
        data class Alternate(val session: ActiveRouteSession) : SelectedRoute
    }

    private val resolveCache = HashMap<ResolveKey, CachedResolve>()
    private val inflightResolves = HashMap<ResolveKey, CompletableDeferred<ResolveComputerRouteResponse>>()
    private val inflightDemands = HashMap<ResolveKey, CompletableDeferred<ResolveComputerRouteResponse>>()
    private val inflightSessions = HashMap<SessionKey, CompletableDeferred<ActiveRouteSession?>>()
    private val suppressions = HashMap<SuppressionKey, Long>()
    private val sessions = HashMap<SessionKey, ActiveRouteSession>()

    private enum class Lifetime { NETWORK, ACCOUNT }
    private val activeProducts = mutableMapOf<Job, Lifetime>()

    internal class ProductRequest(
        val request: Request,
        val client: OkHttpClient,
        val check: () -> Unit,
        val reject: () -> Unit = {},
    )

    // One instance per collection. A grant can only be redeemed on its issuing attachment.
    inner class DesktopRoute {
        private val generation = scopeGeneration.get()
        private val network = networkGeneration.get()
        private var issuer: SelectedRoute? = null

        private fun check() {
            checkScope(generation)
            if (networkGeneration.get() != network) {
                throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH)
            }
            val session = (issuer as? SelectedRoute.Alternate)?.session ?: return
            if (session.expiresAt <= config.clock.nowEpochSecs() ||
                synchronized(this@ComputerConnectionManager) { sessions[session.key] !== session }
            ) throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, session.routeKind)
        }

        // OkHttp enqueues the text frame synchronously. Serialize that handoff with
        // network changes and revocation so a cancelled admission cannot become active.
        fun admit(job: Job, send: () -> Boolean): Boolean = synchronized(this@ComputerConnectionManager) {
            check()
            if (!job.isActive || activeProducts[job] != Lifetime.NETWORK || issuer == null) {
                throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH)
            }
            if (!send()) return@synchronized false
            check()
            if ((issuer as? SelectedRoute.Alternate)?.session?.routeKind != RouteKind.DIRECT) {
                activeProducts[job] = Lifetime.ACCOUNT
            }
            true
        }

        suspend fun prepare(request: Request, client: OkHttpClient, job: Job, ticket: String? = null): ProductRequest {
            check()
            if ((ticket == null) != (issuer == null)) fail(TalosException.Reason.INVALID_REQUEST)
            val product = prepareProduct(request, client, job, ticket, issuer) { issuer = it }
            check()
            return product
        }
    }

    suspend fun prepareProduct(request: Request, client: OkHttpClient, job: Job): ProductRequest =
        prepareProduct(request, client, job, null, null) {}

    private suspend fun prepareProduct(
        request: Request, client: OkHttpClient, job: Job, ticket: String?,
        pinned: SelectedRoute?, onSelected: (SelectedRoute) -> Unit,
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
            val product = ProductRequest(request, client, { checkScope(gen) })
            if (ticket != null) track(job, product)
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
        } else selectRoute(operation, target, gen, skipDirect = false)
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
                ProductRequest(signed, client, { checkScope(gen) })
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
                ProductRequest(signed, alternate.clientFor(session.origin, session.routeKind),
                    { checkActive(gen, session.routeKind, session.networkGen) },
                    { evictSession(session.key) })
            }
        }
        track(job, result)
        return result
    }

    private fun track(job: Job, product: ProductRequest) {
        synchronized(this) {
            product.check()
            activeProducts[job] = Lifetime.NETWORK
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
                    if (shouldEvictSession(e.failureKind)) evictSession(s.key)
                    val canFallback = s.routeKind == RouteKind.DIRECT && !emitted &&
                        (e.failureKind == RouteFailureKind.CONNECTION_REFUSED ||
                            e.failureKind == RouteFailureKind.NO_LOCAL_ROUTE ||
                            e.failureKind == RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH)
                    if (!canFallback) throw e
                    checkScope(gen)
                    val fallback = selectRoute(RouteOperation.SESSION_EVENTS_SUBSCRIBE, sessionId, gen, skipDirect = true)
                    checkScope(gen)
                    val fallbackFlow = when (fallback) {
                        is SelectedRoute.Native -> nativeTransport.routed(this@ComputerConnectionManager).nativeEvents(path, query, nativeHeaders(fallback.negotiatedFallback))
                        is SelectedRoute.Alternate -> openAlternateEvents(fallback.session, sessionId, path, query, gen)
                    }
                    fallbackFlow.collect {
                        checkScope(gen)
                        send(it)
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
        val jobs = synchronized(this) {
            if (revoke) {
                revoked.set(true)
                scopeGeneration.incrementAndGet()
            } else {
                networkGeneration.incrementAndGet()
            }
            val cancelled = activeProducts.filterValues { revoke || it == Lifetime.NETWORK }.keys
            activeProducts.keys.removeAll(cancelled)
            resolveCache.clear()
            inflightResolves.clear()
            inflightDemands.clear()
            inflightSessions.clear()
            suppressions.clear()
            sessions.clear()
            cancelled
        }
        jobs.forEach { it.cancel() }
        alternate.cancelAndEvict()
    }

    private fun shouldEvictSession(kind: RouteFailureKind): Boolean = when (kind) {
        RouteFailureKind.UNAUTHENTICATED,
        RouteFailureKind.ACCESS_REVOKED,
        RouteFailureKind.ACCESS_DENIED,
        RouteFailureKind.GRANT_INVALID_OR_CONSUMED,
        RouteFailureKind.STALE_AUTHORITY_EPOCH,
        RouteFailureKind.FRESHNESS_EXPIRED,
        RouteFailureKind.CONNECTION_REFUSED,
        RouteFailureKind.NO_LOCAL_ROUTE,
        RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH -> true
        else -> false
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
                e.failureKind == RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH
            ) {
                evictSession(session.key)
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
        if (e.failureKind == RouteFailureKind.UNAUTHENTICATED ||
            e.failureKind == RouteFailureKind.ACCESS_REVOKED ||
            e.failureKind == RouteFailureKind.ACCESS_DENIED
        ) {
            evictSession(session.key)
        }
        if (e.failureKind == RouteFailureKind.CONNECTION_REFUSED ||
            e.failureKind == RouteFailureKind.NO_LOCAL_ROUTE
        ) {
            throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, session.routeKind)
        }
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

        val (existingSession, ownedSession) = coalesce(inflightSessions, sessionKey)
        if (existingSession != null) {
            return existingSession.await()
        }
        val deferredSession = ownedSession!!
        try {
            val challenge = try {
                withTimeoutOrNull(config.coldProbeBudgetMs) {
                    sendChallenge(resolved, direct, origin, keyRef, gen, netGen)
                }
            } catch (e: TalosRouteException) {
                if (!e.failureKind.permitsPublicFallback) throw e
                if (e.failureKind.permitsReachabilitySuppression) {
                    recordSuppression(direct.routeId, direct.revision, netGen)
                }
                deferredSession.complete(null)
                return null
            }
            if (challenge == null) {
                recordSuppression(direct.routeId, direct.revision, netGen)
                deferredSession.complete(null)
                return null
            }

            checkScope(gen)
            if (networkGeneration.get() != netGen) {
                throw TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, RouteKind.DIRECT)
            }
            val established = exchangeGrantAndCreateSession(
                resolved, direct, challenge, sessionId, operation, sessionKey, gen, netGen,
            )
            deferredSession.complete(established)
            return established
        } catch (t: Throwable) {
            deferredSession.completeExceptionally(t)
            throw t
        } finally {
            synchronized(this) {
                if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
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
            var acquiredDemandId: String? = null
            var drainConflict: TalosRouteException? = null
            try {
                if (pub.readiness == RouteReadiness.WAKEABLE ||
                    pub.readiness == RouteReadiness.STARTING ||
                    pub.readiness == RouteReadiness.DRAINING
                ) {
                    val (demandId, readyResolved) = activateTunnelDemand(
                        sessionId, listOf(operation), gen, netGen, deadlineMonoMs,
                    )
                    acquiredDemandId = demandId
                    resolved = readyResolved
                    pub = resolved.publicForwarder
                }
                checkScope(gen)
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
                    resolved.deploymentRevision, descriptor.revision, descriptor.hostIncarnation, resolved.authorityEpoch, keyRef, netGen,
                )
                findExactWarmSession(sessionKey, gen)?.let { return SelectedRoute.Alternate(it) }

                val (existingSession, ownedSession) = coalesce(inflightSessions, sessionKey)
                if (existingSession != null) {
                    val shared = existingSession.await()
                        ?: throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.TUNNEL)
                    return SelectedRoute.Alternate(shared)
                }
                val deferredSession = ownedSession!!
                val session = try {
                    val challenge = sendChallenge(resolved, descriptor, origin, keyRef, gen, netGen)
                    checkScope(gen)
                    val established = exchangeGrantAndCreateSession(
                        resolved, descriptor, challenge, sessionId, operation, sessionKey, gen, netGen,
                    )
                    deferredSession.complete(established)
                    established
                } catch (t: Throwable) {
                    deferredSession.completeExceptionally(t)
                    throw t
                } finally {
                    synchronized(this) {
                        if (inflightSessions[sessionKey] === deferredSession) inflightSessions.remove(sessionKey)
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
                acquiredDemandId?.let { releaseDemand(it, gen) }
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

    private suspend fun activateTunnelDemand(
        sessionId: String,
        operations: List<RouteOperation>,
        gen: Long,
        netGen: Long,
        deadlineMonoMs: Long,
    ): Pair<String?, ResolveComputerRouteResponse> {
        val key = ResolveKey(config.deviceKeyId, sessionId, operations, netGen, gen)
        val (existing, owned) = coalesce(inflightDemands, key)
        if (existing != null) return null to existing.await()

        val deferred = owned!!
        var demandId: String? = null
        try {
            val req = AcquireRouteDemandRequest(config.nonceGenerator(), config.deviceKeyId, sessionId, operations)
            val body = wire.parseToJsonElement(wire.encodeToString(req)) as JsonObject
            val ack = try {
                demand("v1/computers/${controlTransport.segment(nodeId)}/demand", gen, body)
                    .read<AcquireRouteDemandResponse>()
            } catch (e: TalosException) {
                throw mapControlException(e, RouteKind.TUNNEL)
            }
            demandId = ack.demandId
            checkScope(gen)

            var pollDelayMs = ack.retryAfterMs.coerceIn(10L, 1000L)
            repeat(20) { attempt ->
                checkScope(gen)
                val remainingMs = deadlineMonoMs - config.clock.monotonicMs()
                if (remainingMs <= 0L || config.clock.nowEpochSecs() >= ack.expiresAt) {
                    throw TalosRouteException(RouteFailureKind.REACHABILITY_TIMEOUT, RouteKind.TUNNEL)
                }
                if (attempt > 0 || ack.readiness != RouteReadiness.READY) {
                    delay(minOf(pollDelayMs, remainingMs))
                }
                checkScope(gen)
                val resolved = fetchResolve(sessionId, operations, lanDirectVersion = null, gen = gen)
                when (resolved.publicForwarder.readiness) {
                    RouteReadiness.READY -> {
                        cacheResolve(key, resolved)
                        deferred.complete(resolved)
                        return demandId to resolved
                    }
                    RouteReadiness.WAKEABLE, RouteReadiness.STARTING, RouteReadiness.DRAINING ->
                        pollDelayMs = (pollDelayMs * 2).coerceAtMost(2000L)
                    RouteReadiness.UNAVAILABLE ->
                        throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.TUNNEL)
                }
            }
            throw TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, RouteKind.TUNNEL)
        } catch (t: Throwable) {
            deferred.completeExceptionally(t)
            demandId?.let { releaseDemand(it, gen) }
            throw t
        } finally {
            synchronized(this) { if (inflightDemands[key] === deferred) inflightDemands.remove(key) }
        }
    }

    private suspend fun resolveCoalesced(
        sessionId: String,
        operations: List<RouteOperation>,
        lanDirectVersion: Int?,
        gen: Long,
        netGen: Long,
    ): ResolveComputerRouteResponse {
        val key = ResolveKey(config.deviceKeyId, sessionId, operations, netGen, gen)
        val nowMono = config.clock.monotonicMs()
        val (existing, owned) = synchronized(this) {
            val cached = resolveCache[key]
            if (cached != null && nowMono < cached.expiresMonoMs &&
                cached.response.expiresAt > config.clock.nowEpochSecs()
            ) {
                return cached.response
            }
            resolveCache.remove(key)
            coalesceLocked(inflightResolves, key)
        }
        if (existing != null) return existing.await()
        val deferred = owned!!
        try {
            val resolved = fetchResolve(sessionId, operations, lanDirectVersion, gen)
            cacheResolve(key, resolved)
            deferred.complete(resolved)
            return resolved
        } catch (t: Throwable) {
            deferred.completeExceptionally(t)
            throw t
        } finally {
            synchronized(this) { if (inflightResolves[key] === deferred) inflightResolves.remove(key) }
        }
    }

    private fun cacheResolve(key: ResolveKey, resolved: ResolveComputerRouteResponse) {
        val remainingSecs = (resolved.expiresAt - config.clock.nowEpochSecs()).coerceIn(0L, config.descriptorCacheMaxSecs)
        if (remainingSecs > 0L) {
            val expiresMono = config.clock.monotonicMs() + remainingSecs * 1000L
            synchronized(this) {
                if (scopeGeneration.get() == key.scopeGen && networkGeneration.get() == key.networkGen) {
                    resolveCache[key] = CachedResolve(resolved, expiresMono)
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
            origin, sessionResp.allowedOperations.toSet(), sessionResp.expiresAt, gen, netGen, sessionKey,
        )
        synchronized(this) {
            if (scopeGeneration.get() == gen && networkGeneration.get() == netGen) sessions[sessionKey] = active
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

    private fun mapControlException(e: TalosException, kind: RouteKind?): TalosRouteException = when (e.reason) {
        TalosException.Reason.UNAUTHORIZED -> TalosRouteException(RouteFailureKind.UNAUTHENTICATED, kind, e.code)
        TalosException.Reason.FORBIDDEN -> TalosRouteException(RouteFailureKind.ACCESS_DENIED, kind, e.code)
        TalosException.Reason.UNAVAILABLE -> TalosRouteException(RouteFailureKind.LEASE_UNAVAILABLE_OR_EXPIRED, kind, e.code)
        TalosException.Reason.NETWORK -> TalosRouteException(RouteFailureKind.TRANSPORT_LOST_BEFORE_DISPATCH, kind, e.code)
        else -> TalosRouteException(RouteFailureKind.MALFORMED_DISCOVERY, kind, e.code)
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
            return sessions.values.firstOrNull {
                it.routeKind == kind &&
                    it.key.targetSessionId == sessionId &&
                    it.key.deviceKeyId == config.deviceKeyId &&
                    operation in it.allowedOperations &&
                    it.scopeGen == gen &&
                    it.networkGen == netGen &&
                    it.expiresAt > nowSecs
            }
        }
    }

    private fun findExactWarmSession(key: SessionKey, gen: Long): ActiveRouteSession? {
        val nowSecs = config.clock.nowEpochSecs()
        synchronized(this) {
            val found = sessions[key] ?: return null
            if (found.scopeGen == gen && found.networkGen == key.networkGen && found.expiresAt > nowSecs) return found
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
            val until = suppressions[key] ?: return false
            if (nowMono < until) return true
            suppressions.remove(key)
            return false
        }
    }

    private fun recordSuppression(routeId: String, revision: Long, netGen: Long) {
        val key = SuppressionKey(routeId, revision, netGen)
        val until = config.clock.monotonicMs() + config.reachabilitySuppressionMs
        synchronized(this) {
            if (networkGeneration.get() == netGen) suppressions[key] = until
        }
    }
}

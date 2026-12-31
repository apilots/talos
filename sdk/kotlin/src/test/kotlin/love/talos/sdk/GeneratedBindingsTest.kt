package love.talos.sdk

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.single
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.encodeToJsonElement
import love.talos.sdk.generated.AgentConfigValue
import love.talos.sdk.generated.ModelSelection
import love.talos.sdk.generated.SwarmOwnerAction
import love.talos.sdk.generated.SwarmPlanDecision
import love.talos.sdk.generated.ConfigGetRequest
import love.talos.sdk.generated.ConfigPath
import love.talos.sdk.generated.ConfigResponse
import love.talos.sdk.generated.SessionMessageSendPolicy
import love.talos.sdk.generated.SessionPatchRequest
import love.talos.sdk.generated.PrimaryTurnOutcomeKind
import love.talos.sdk.generated.AgentAuthenticationState
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import love.talos.sdk.TalosException.Reason.FORBIDDEN
import love.talos.sdk.TalosException.Reason.INVALID_REQUEST
import love.talos.sdk.TalosException.Reason.UNAUTHORIZED
import love.talos.sdk.TalosException.Reason.UNAVAILABLE
import love.talos.sdk.generated.GatewayOperation
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okio.ByteString
import okio.ByteString.Companion.encodeUtf8
import okhttp3.mockwebserver.MockWebServer
import java.util.concurrent.TimeUnit
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class GeneratedBindingsTest {
    private val server = MockWebServer()
    private val client: TalosClient = Connections(server.url("/"))
    private val credential = Credential("actor", "Alex", "token")
    private val gateway: GatewayClient = client.forComputer(credential, "demo-mac")

    @AfterTest
    fun close() = server.shutdown()

    private fun enqueueSuccess(data: String = """{"ok":true}""") {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$data}"""))
    }

    private fun takeRequest() = checkNotNull(server.takeRequest(2, TimeUnit.SECONDS))

    private fun scopedRequest(method: String, path: String) = takeRequest().apply {
        assertEquals(method, this.method)
        assertEquals(path, this.path)
        assertEquals("Bearer token", getHeader("Authorization"))
        assertEquals("demo-mac", getHeader("x-talos-computer"))
    }

    @Test
    fun accountLogoutClosesOnlyMatchingSubscriptions() = runBlocking {
        withTimeout(5000) {
            val root = Transport(server.url("/"))
            val selected = root.scoped(credential, "computer-a")
            val other = root.scoped(Credential("second", "Alex", "another-token"), "computer-a")
            val ready = CompletableDeferred<Unit>()
            val otherReady = CompletableDeferred<Unit>()
            val release = CompletableDeferred<Unit>()
            val first = launch {
                selected.subscription(flow<Unit> {
                    ready.complete(Unit)
                    awaitCancellation()
                }).collect {}
            }
            val second = async {
                other.subscription(flow {
                    otherReady.complete(Unit)
                    release.await()
                    emit("last")
                }).single()
            }
            ready.await()
            otherReady.await()
            enqueueSuccess("""{"success":true}""")
            root.scoped(Credential("actor", "Alex", "token")).api.authLogout()
            first.join()
            assertTrue(second.isActive)
            release.complete(Unit)
            assertEquals("last", second.await())
        }
    }

    @Test
    fun retryAndSubscribeToAdmittedTurn() = runBlocking {
        val input = decode<JsonObject>("""{"content":[{"type":"text","text":"continue"}]}""")
        enqueueSuccess("""{"requestId":"req-2","sessionId":"s","turnId":"t","messageId":"m","status":"accepted"}""")
        val admission = gateway.turnRetry("s", "client-2", "prior", input)
        assertEquals(Admission("t", AdmissionStatus.ACCEPTED, "m"), admission)
        val retry = scopedRequest("POST", "/v1/turns/retry")
        assertEquals("retry_client-2_prior", retry.getHeader("idempotency-key"))
        assertEquals(buildJsonObject {
            put("sessionId", "s")
            put("clientMessageId", "client-2")
            put("retryOfMessageId", "prior")
            put("input", input)
        }, decode<JsonObject>(retry.body.readUtf8()))

        val record = decode<JsonObject>("""{
            "eventId":"ev_00000000000000000002","eventSeq":2,"persistedAt":123,
            "event":{"type":"agent","data":{"identity":{"sessionId":"s","turnId":"t"},
                "sequence":1,"occurredAt":123,"payload":{"type":"turnStarted","data":{}}}}
        }""")
        server.enqueue(MockResponse().setHeader("Content-Type", "text/event-stream")
            .setBody("event: timeline/turn/started\ndata: $record\n\n" +
                "event: subscription/terminated\ndata: {\"reason\":\"completed\",\"message\":\"Done\"}\n\n"))
        val cursor = "ev_00000000000000000001"
        val event = gateway.sessionEvents("s", cursor, admission.turnId, closeWhenIdle = false,
            closeOnTerminal = true, limit = 20).single()
        assertEquals(SessionEvent("timeline/turn/started", record), event)
        val events = scopedRequest("GET", "/v1/sessions/s/events?after_event_id=$cursor&turn_id=t" +
            "&close_when_idle=false&close_on_terminal=true&limit=20")
        assertEquals("text/event-stream", events.getHeader("Accept"))
    }

    @Test
    fun configBindingsSendComputerTargetAndDecodeFixtureResponses() = runBlocking {
        val path = "sessionMessageSendPolicy"
        enqueueSuccess("""{"type":"$path","policy":"queue"}""")
        assertEquals("queue", gateway.configGet(path).required("policy"))
        scopedRequest("GET", "/v1/config/$path?nodeId=demo-mac")
        enqueueSuccess("""{"type":"$path","policy":"queue"}""")
        val policy = gateway.typed.configGet(ConfigGetRequest(path = ConfigPath.sessionMessageSendPolicy))
        assertEquals(SessionMessageSendPolicy.queue, (policy as ConfigResponse.SessionMessageSendPolicyVariant).policy)
        scopedRequest("GET", "/v1/config/$path?nodeId=demo-mac")
        val value = decode<JsonObject>("""{"type":"$path","value":"steer"}""")
        enqueueSuccess("""{"type":"$path","policy":"steer"}""")
        assertEquals("steer", gateway.configUpdate(value).required("policy"))
        val update = scopedRequest("PUT", "/v1/config?nodeId=demo-mac")
        assertEquals(value, decode<JsonObject>(update.body.readUtf8()))

        // Tests the HTTP dispatch contract only. The current service rejects config deletion.
        enqueueSuccess("""{"success":true}""")
        assertTrue(gateway.configDelete("webSearch"))
        val delete = scopedRequest("POST", "/v1/app/request")
        assertEquals(buildJsonObject {
            put("method", "config/delete")
            putJsonObject("params") {
                put("nodeId", "demo-mac")
                put("path", "webSearch")
            }
        }, decode<JsonObject>(delete.body.readUtf8()))
    }

    @Test
    fun desktopRedeemsGrantInFirstFrameAndExchangesBinaryMedia() = runBlocking {
        withTimeout(10_000) {
            val streamId = "06ea22e7-5ff1-4cf0-bca0-e48e57257999"
            val request = buildJsonObject {
                put("targetId", "managed")
                put("viewerId", "63ecabb9-b19b-4ef6-9b8b-cf48f9a73688")
                put("generation", "2bb8d350-b48d-42e0-baf5-ce1d18091cab")
                put("inputMode", "readOnly")
                put("controllerId", JsonNull)
                put("inputEpoch", JsonNull)
            }
            val grant = buildJsonObject {
                request.filterKeys { it != "targetId" }.forEach { (key, value) -> put(key, value) }
                put("streamId", streamId)
                put("ticket", "one-use")
                put("expiresAt", System.currentTimeMillis() / 1000 + 30)
            }
            enqueueSuccess(grant.toString())
            val admission = CompletableDeferred<String>()
            val response = CompletableDeferred<List<ByteString>>()
            val chunks = mutableListOf<ByteString>()
            val greeting = "RFB 003.008\n".encodeUtf8()
            server.enqueue(MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                override fun onMessage(webSocket: WebSocket, text: String) {
                    admission.complete(text)
                    webSocket.send(greeting)
                }

                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    chunks.add(bytes)
                    if (chunks.size == 2) {
                        response.complete(chunks.toList())
                        webSocket.close(1000, null)
                    }
                }
            }))
            val packet = "x".repeat(64 * 1024).encodeUtf8()
            val first = gateway.desktopStream(request, flowOf(packet.toByteArray() + greeting.toByteArray())).single()
            assertEquals(greeting.utf8(), first.decodeToString())
            assertEquals(listOf(packet, greeting), response.await())
            assertEquals(buildJsonObject {
                put("ticket", "one-use")
                put("accessToken", "token")
            }, decode<JsonObject>(admission.await()))
            val open = scopedRequest("POST", "/v1/desktop/open")
            assertEquals(request + ("nodeId" to JsonPrimitive("demo-mac")), decode<JsonObject>(open.body.readUtf8()))
            val upgrade = takeRequest()
            assertEquals("/v1/desktop/stream?streamId=$streamId", upgrade.path)
            assertEquals(server.url("/").toString().removeSuffix("/"), upgrade.getHeader("Origin"))
            assertEquals("websocket", upgrade.getHeader("Upgrade"))
        }
    }

    @Test
    fun talosClientAndLegacyTalosPreserveCompatibilityWithoutProvisioningNetworkCalls() = runBlocking {
        // Legacy Talos entry point and new TalosClient.forComputer / withCredential.forComputer
        val legacy: Talos = Connections(server.url("/"))
        val legacyGateway: Gateway = legacy.gateway(credential, "demo-mac")
        val boundClient: BoundTalosClient = client.withCredential(credential)
        val boundGateway: GatewayClient = boundClient.forComputer("demo-mac")

        // Binding a computer must perform zero network requests.
        assertEquals(0, server.requestCount)

        // The account directory can address another computer without the selected computer header.
        enqueueSuccess("""{"nodeId":"other"}""")
        assertEquals("other", boundGateway.computerRead(buildJsonObject { put("nodeId", "other") }).required("nodeId"))
        val directory = takeRequest()
        assertEquals("/v1/computers/other", directory.path)
        assertNull(directory.getHeader("x-talos-computer"))
        assertEquals("Bearer token", directory.getHeader("Authorization"))

        // Native flow works on legacy Gateway and new GatewayClient
        enqueueSuccess("""{"sessions":[]}""")
        assertTrue(legacyGateway.recent().sessions.isEmpty())
        assertEquals("/v1/sessions?nodeId=demo-mac&withoutProject=true&limit=20", takeRequest().path)

        // Generated binding works on GatewayClient bound via BoundTalosClient.forComputer
        enqueueSuccess("""{"sessionId":"s1"}""")
        val sideChat = boundGateway.sessionSideChat(buildJsonObject {
            put("sessionId", "s1")
            put("text", "check")
        })
        assertEquals("s1", sideChat.required("sessionId"))
        val req = takeRequest()
        assertEquals("POST", req.method)
        assertEquals("/v1/sessions/s1/side-chat", req.path)
        assertEquals("demo-mac", req.getHeader("x-talos-computer"))
        assertEquals("Bearer token", req.getHeader("Authorization"))
    }

    @Test
    fun mcpCallbackBrowserUrlMatchesAnonymousRequest() = runBlocking {
        val url = TalosClient.mcpOauthCallbackUrl(server.url("/").toString(), "state+1", code = "a&b")
        assertEquals(0, server.requestCount)
        server.enqueue(MockResponse().setBody("complete"))
        assertEquals("complete", client.mcpOauthCallback("state+1", code = "a&b"))
        val request = takeRequest()
        assertEquals(url, request.requestUrl.toString())
        assertEquals("state+1", request.requestUrl?.queryParameter("state"))
        assertEquals("a&b", request.requestUrl?.queryParameter("code"))
        assertNull(request.getHeader("Authorization"))
    }

    // These optional bindings are outside the shared remote-client positive profile.
    @Test
    fun artifactAndSwarmBindingsPreservePayloads() = runBlocking {
        enqueueSuccess()
        gateway.artifactList(buildJsonObject { put("cursor", "c1") })
        scopedRequest("GET", "/v1/artifacts?cursor=c1")

        enqueueSuccess()
        gateway.artifactPublish(buildJsonObject {
            putJsonObject("request") { put("name", "file") }
            put("dataBase64", "YWJj")
        })
        assertTrue(scopedRequest("POST", "/v1/artifacts").body.readUtf8().contains("abc"))

        val params = buildJsonObject { put("marker", "m1") }
        for (operation in GatewayOperation.entries.filter { it.route.wire.startsWith("swarm/") }) {
            enqueueSuccess()
            gateway.call(operation, params)
            val request = scopedRequest("POST", "/v1/app/request")
            val body = decode<JsonObject>(request.body.readUtf8())
            assertEquals(operation.route.wire, body.required("method"))
            assertEquals(params, body.obj("params"))
        }
    }

    @Test
    fun mixedWireValuesRoundTripInsideGeneratedModels() {
        val selection = decode<JsonObject>("""{"modelRef":{"id":"m","provider":"p"},
            "agentOptions":{"id":"false","enabled":false}}""")
        val model = selection.read<ModelSelection>()
        assertEquals(AgentConfigValue.Text("false"), model.agentOptions?.get("id"))
        assertEquals(AgentConfigValue.Flag(false), model.agentOptions?.get("enabled"))
        assertEquals(selection, wire.encodeToJsonElement(model))

        val edit = """{"edit":{"costWarning":"review","members":[],"successCriteria":["done"]}}"""
        for (action in listOf("\"confirm\"", "\"reject\"", "\"cancel\"", edit)) {
            val payload = decode<JsonObject>("""{"taskId":"task","clientRequestId":"request","action":$action,
                "expectedRevision":{"objectiveRevision":2,"planRevision":1}}""")
            val decision = payload.read<SwarmPlanDecision>()
            when (val command = decision.action) {
                SwarmOwnerAction.Confirm -> assertEquals("\"confirm\"", action)
                SwarmOwnerAction.Reject -> assertEquals("\"reject\"", action)
                SwarmOwnerAction.Cancel -> assertEquals("\"cancel\"", action)
                is SwarmOwnerAction.Edit -> assertEquals(listOf("done"), command.plan.successCriteria)
            }
            assertEquals(payload, wire.encodeToJsonElement(decision))
        }
    }

    @Test
    fun omittedVsNullEnumsAndRestStrippingPreserveWireSemantics() = runBlocking {
        // 1. JSON mode: omitted key stays absent, explicit JsonNull is serialized as null.
        enqueueSuccess("""{"session":{"id":"s1"}}""")
        gateway.sessionPatch(buildJsonObject {
            put("sessionId", "s1")
            put("title", JsonNull)
            // pinned is omitted
        })
        val patchBody = decode<JsonObject>(takeRequest().body.readUtf8())
        assertTrue("title" in patchBody)
        assertEquals(JsonNull, patchBody["title"])
        assertFalse("pinned" in patchBody)
        val patch = SessionPatchRequest(sessionId = "s1", title = PatchField.Value(null))
        assertEquals(patchBody, wire.encodeToJsonElement(patch))
        assertEquals(PatchField.Value(null), patchBody.read<SessionPatchRequest>().title)
        assertEquals(PatchField.Omitted, patchBody.read<SessionPatchRequest>().pinned)
        assertEquals(JsonPrimitive("reply"), wire.encodeToJsonElement(PrimaryTurnOutcomeKind.reply))
        assertEquals(JsonPrimitive("authenticated"), wire.encodeToJsonElement(AgentAuthenticationState.authenticated))

        // 2. JSON_REST mode: path param stripped, explicit null preserved, omitted absent.
        enqueueSuccess("""{"file":{"fileId":"f1"}}""")
        gateway.fileUpdate(buildJsonObject {
            put("fileId", "f1")
            put("tags", JsonNull)
        })
        val fileReq = takeRequest()
        assertEquals("PATCH", fileReq.method)
        assertEquals("/v1/files/f1", fileReq.path)
        val fileBody = decode<JsonObject>(fileReq.body.readUtf8())
        assertFalse("fileId" in fileBody)
        assertTrue("tags" in fileBody)
        assertEquals(JsonNull, fileBody["tags"])
        assertFalse("metadata" in fileBody)

        // 3. QUERY_REST mode: path param encoded & stripped, null omitted, boolean/string encoded.
        enqueueSuccess("""{"subagents":[]}""")
        gateway.sessionSubagents(buildJsonObject {
            put("sessionId", "s/1")
            put("sides", true)
            put("cursor", JsonNull)
        })
        val subReq = takeRequest()
        assertEquals("/v1/sessions/s%2F1/subagents", subReq.requestUrl?.encodedPath)
        assertEquals("true", subReq.requestUrl?.queryParameter("sides"))
        assertNull(subReq.requestUrl?.queryParameter("cursor"))
        assertNull(subReq.requestUrl?.queryParameter("sessionId"))

        // 4. QUERY mode with enum array + computer scope nodeId injection.
        enqueueSuccess("""{"entries":[]}""")
        gateway.memoryEntryList(buildJsonObject {
            put("kinds", JsonArray(listOf(JsonPrimitive("fact"), JsonPrimitive("preference"))))
            put("importance", JsonNull)
        })
        val memReq = takeRequest()
        assertEquals("/v1/memory/entries", memReq.requestUrl?.encodedPath)
        assertEquals("demo-mac", memReq.requestUrl?.queryParameter("nodeId"))
        assertEquals("fact,preference", memReq.requestUrl?.queryParameter("kinds"))
        assertNull(memReq.requestUrl?.queryParameter("importance"))

        enqueueSuccess("{}")
        gateway.call("session/list", buildJsonObject { put("states", JsonArray(emptyList())) })
        assertNull(takeRequest().requestUrl?.queryParameter("states"))

        // 5. POST with query mode (config/reload) + nullParams (computer/local).
        enqueueSuccess("""{"reloaded":true}""")
        gateway.configReload()
        val reloadReq = takeRequest()
        assertEquals("POST", reloadReq.method)
        assertEquals("/v1/config/reload?nodeId=demo-mac", reloadReq.path)

        enqueueSuccess("""{"nodeId":"demo-mac"}""")
        gateway.computerLocal()
        val localReq = takeRequest()
        assertEquals("GET", localReq.method)
        assertEquals("/v1/computers/local", localReq.path)
    }

    @Test
    fun validationAndServerErrorsFailClosedWithoutMutationRetry() = runBlocking {
        // Unknown operation fails before dispatch.
        val unknown = assertFailsWith<TalosException> {
            gateway.call("unknown/op")
        }
        assertEquals(INVALID_REQUEST, unknown.reason)
        assertEquals("unknownOperation", unknown.code)

        // Cross-computer nodeId fails before dispatch.
        assertEquals(
            INVALID_REQUEST,
            assertFailsWith<TalosException> {
                gateway.agentProviderList(buildJsonObject { put("nodeId", "other-mac") })
            }.reason,
        )

        for ((wire, params) in listOf(
            "agent/create" to buildJsonObject { putJsonObject("agentRef") { put("nodeId", "other") } },
            "builtinJob/list" to buildJsonObject { put("computerId", "other") },
            "agent/create" to buildJsonObject { putJsonObject("source") { put("nodeId", "other") } },
            "session/list" to buildJsonObject { put("states", JsonArray(listOf(JsonPrimitive("a,b")))) },
        )) {
            assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { gateway.call(wire, params) }.reason)
        }

        // Path traversal segment fails before dispatch.
        assertEquals(
            INVALID_REQUEST,
            assertFailsWith<TalosException> {
                gateway.sessionGet(buildJsonObject { put("sessionId", "..") })
            }.reason,
        )

        // Non-empty params on nullParams route fails before dispatch.
        assertEquals(
            INVALID_REQUEST,
            assertFailsWith<TalosException> {
                gateway.call(GatewayOperation.COMPUTER_LOCAL, buildJsonObject { put("extra", 1) })
            }.reason,
        )
        assertEquals(0, server.requestCount)

        // Enveloped error maps code & reason without leaking message text.
        server.enqueue(
            MockResponse().setResponseCode(403).setBody(
                """{"status":"error","error":{"code":"permissionDenied","message":"secret details"}}""",
            ),
        )
        val forbidden = assertFailsWith<TalosException> {
            gateway.sessionGet(buildJsonObject { put("sessionId", "s1") })
        }
        assertEquals(FORBIDDEN, forbidden.reason)
        assertEquals("permissionDenied", forbidden.code)
        assertFalse(forbidden.toString().contains("secret details"))

        // Mutation never retries on 401 or 503.
        server.enqueue(MockResponse().setResponseCode(401))
        assertEquals(
            UNAUTHORIZED,
            assertFailsWith<TalosException> {
                gateway.sessionClose(buildJsonObject { put("sessionId", "s1") })
            }.reason,
        )
        server.enqueue(MockResponse().setResponseCode(503).setHeader("Retry-After", "0"))
        assertEquals(
            UNAVAILABLE,
            assertFailsWith<TalosException> {
                gateway.sessionClose(buildJsonObject { put("sessionId", "s1") })
            }.reason,
        )
        assertEquals(3, server.requestCount)
    }
}

package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import love.talos.sdk.TalosException.Reason.FORBIDDEN
import love.talos.sdk.TalosException.Reason.INVALID_REQUEST
import love.talos.sdk.TalosException.Reason.UNAUTHORIZED
import love.talos.sdk.TalosException.Reason.UNAVAILABLE
import love.talos.sdk.generated.GatewayHttpBindings
import love.talos.sdk.generated.GatewayHttpMode
import love.talos.sdk.generated.GatewayHttpScope
import love.talos.sdk.generated.GatewayOperation
import okhttp3.mockwebserver.MockResponse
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

    private fun contractRoutes(): List<JsonObject> {
        val text = checkNotNull(javaClass.getResource("/gateway-http.json")).readText()
        return Json.parseToJsonElement(text).jsonArray.map { it.jsonObject }
    }

    private fun verifyCoverage(
        expectedRoutes: List<JsonObject>,
        registered: Map<String, GatewayOperation>,
    ) {
        val missing = expectedRoutes.map { it.required("wire") }.filter { it !in registered }
        if (missing.isNotEmpty()) {
            throw AssertionError("Missing generated Kotlin bindings for routes: $missing")
        }
        val extra = registered.keys - expectedRoutes.map { it.required("wire") }.toSet()
        if (extra.isNotEmpty()) {
            throw AssertionError("Unexpected extra Kotlin bindings: $extra")
        }
    }

    @Test
    fun generatedInventoryMatchesPinnedContractsAndDetectsRemoval() {
        val routes = contractRoutes()
        assertEquals(106, routes.size)
        verifyCoverage(routes, GatewayOperation.byWire)

        // Deliberately removing a required binding must fail coverage verification.
        val withoutSideChat = GatewayOperation.byWire - "session/sideChat"
        assertFailsWith<AssertionError> {
            verifyCoverage(routes, withoutSideChat)
        }

        val bindingMethods = GatewayHttpBindings::class.java.methods.map { it.name }.toSet()
        for (row in routes) {
            val wire = row.required("wire")
            val op = assertNotNull(GatewayOperation.fromWire(wire), "Missing enum for $wire")
            assertEquals(row.required("verb"), op.route.verb.name, "Verb mismatch for $wire")
            assertEquals(row.required("path"), op.route.path, "Path mismatch for $wire")
            val expectedMode = when (row.required("mode")) {
                "none" -> GatewayHttpMode.NONE
                "query" -> GatewayHttpMode.QUERY
                "queryRest" -> GatewayHttpMode.QUERY_REST
                "json" -> GatewayHttpMode.JSON
                "jsonRest" -> GatewayHttpMode.JSON_REST
                else -> error("Unknown mode")
            }
            val expectedScope = when (row.required("scope")) {
                "none" -> GatewayHttpScope.NONE
                "computer" -> GatewayHttpScope.COMPUTER
                else -> error("Unknown scope")
            }
            assertEquals(expectedMode, op.route.mode, "Mode mismatch for $wire")
            assertEquals(expectedScope, op.route.scope, "Scope mismatch for $wire")
            assertTrue(
                op.route.methodName in bindingMethods,
                "Missing generated method ${op.route.methodName} for $wire",
            )
        }
        assertTrue(GatewayOperation.INVENTORY_DIGEST.length == 64)
        assertTrue(GatewayOperation.PROTOCOL_MAJOR >= 0)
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
    fun allMappedOperationsExecuteRealHttpRequestsWithExpectedEncoding() = runBlocking {
        val pathParamPattern = Regex("\\{([^}]+)}")
        for (op in GatewayOperation.entries) {
            val route = op.route
            val params = if (route.nullParams) {
                null
            } else {
                buildJsonObject {
                    for (match in pathParamPattern.findAll(route.path)) {
                        when (val expr = match.groupValues[1]) {
                            "agentRef.agentId" -> putJsonObject("agentRef") { put("agentId", "agent+1") }
                            "nodeId" -> if (route.scope != GatewayHttpScope.COMPUTER) put("nodeId", "demo-mac")
                            "sessionId" -> put("sessionId", "sess+1")
                            "project_id" -> put("project_id", "proj+1")
                            "fileId" -> put("fileId", "file+1")
                            "date" -> put("date", "2026-12-30")
                            "memoryId" -> put("memoryId", "mem+1")
                            else -> put(expr, "val")
                        }
                    }
                    when (route.mode) {
                        GatewayHttpMode.QUERY, GatewayHttpMode.QUERY_REST -> put("cursor", "c1")
                        GatewayHttpMode.JSON, GatewayHttpMode.JSON_REST -> put("marker", "m1")
                        GatewayHttpMode.NONE -> Unit
                    }
                }
            }

            enqueueSuccess("""{"wire":"${route.wire}"}""")
            val response = gateway.call(op, params)
            assertEquals(route.wire, response.required("wire"))

            val req = takeRequest()
            assertEquals(route.verb.name, req.method, "HTTP verb mismatch for ${route.wire}")
            assertEquals("Bearer token", req.getHeader("Authorization"), "Missing auth for ${route.wire}")
            assertEquals("demo-mac", req.getHeader("x-talos-computer"), "Missing computer header for ${route.wire}")

            val url = checkNotNull(req.requestUrl)
            assertFalse(url.encodedPath.contains('{'), "Unresolved path template for ${route.wire}: ${url.encodedPath}")
            assertTrue(url.encodedPath.startsWith("/v1/"), "Unexpected path for ${route.wire}: ${url.encodedPath}")

            val bodyText = req.body.readUtf8()
            when (route.mode) {
                GatewayHttpMode.NONE -> {
                    assertEquals(0, url.querySize, "Expected no query params for ${route.wire}")
                    assertEquals("", bodyText, "Expected empty body for ${route.wire}")
                }
                GatewayHttpMode.QUERY -> {
                    assertEquals("c1", url.queryParameter("cursor"), "Missing query param for ${route.wire}")
                    if (route.scope == GatewayHttpScope.COMPUTER) {
                        assertEquals("demo-mac", url.queryParameter("nodeId"), "Missing scoped nodeId for ${route.wire}")
                    }
                    assertEquals("", bodyText, "Expected empty body for ${route.wire}")
                }
                GatewayHttpMode.QUERY_REST -> {
                    assertEquals("c1", url.queryParameter("cursor"), "Missing query param for ${route.wire}")
                    for (match in pathParamPattern.findAll(route.path)) {
                        val topKey = match.groupValues[1].substringBefore('.')
                        assertNull(url.queryParameter(topKey), "Path key $topKey leaked to query for ${route.wire}")
                    }
                    if (route.scope == GatewayHttpScope.COMPUTER) {
                        assertEquals("demo-mac", url.queryParameter("nodeId"), "Missing scoped nodeId for ${route.wire}")
                    }
                    assertEquals("", bodyText, "Expected empty body for ${route.wire}")
                }
                GatewayHttpMode.JSON -> {
                    val body = decode<JsonObject>(bodyText)
                    assertEquals("m1", body.required("marker"), "Missing JSON field for ${route.wire}")
                    if (route.scope == GatewayHttpScope.COMPUTER) {
                        assertEquals("demo-mac", body.required("nodeId"), "Missing scoped nodeId in JSON for ${route.wire}")
                    }
                }
                GatewayHttpMode.JSON_REST -> {
                    val body = decode<JsonObject>(bodyText)
                    assertEquals("m1", body.required("marker"), "Missing JSON field for ${route.wire}")
                    for (match in pathParamPattern.findAll(route.path)) {
                        val topKey = match.groupValues[1].substringBefore('.')
                        assertFalse(topKey in body, "Path key $topKey leaked to JSON body for ${route.wire}")
                    }
                }
            }
        }
        assertEquals(GatewayOperation.entries.size, server.requestCount)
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
            "computer/delete" to buildJsonObject { put("nodeId", "other") },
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

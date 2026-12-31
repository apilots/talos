package love.talos.sdk

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import okhttp3.mockwebserver.SocketPolicy
import java.net.InetAddress
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/**
 * Verifies S3ConformanceAdapter end-to-end against P9-schema-compliant loopback responses.
 */
class S3ConformanceAdapterTest {
    private val server = MockWebServer()
    private val token = "talos-test-token-synthetic-junit"

    @AfterTest
    fun close() = server.shutdown()

    private fun baseInput(extra: Map<String, JsonPrimitive> = emptyMap()): String = buildJsonObject {
        put("targetComputer", "computer-a")
        put("alternateComputer", "computer-b")
        put("sessionId", "demo-session")
        put("previewId", "demo-preview-1")
        put("entryPath", "report.txt")
        put("bearerToken", token)
        putJsonObject("casePayloads") {
            putJsonObject("project-first-turn") {
                put("clientRequestId", "req-s3-1")
            }
        }
        for ((k, v) in extra) put(k, v)
    }.toString()

    private fun ok(data: String) = MockResponse().setBody("""{"status":"success","data":$data}""")

    private fun originUrl(): String = "http://127.0.0.1:${server.port}"

    private fun startLoopback() {
        server.start(InetAddress.getByName("127.0.0.1"), 0)
    }

    @Test
    fun targetIsolationAndLogoutPassesAgainstP9Responses() {
        startLoopback()
        val requests = CopyOnWriteArrayList<RecordedRequest>()
        val identity = """{"sessionId":"demo-session","turnId":"demo-turn"}"""
        val metrics = """{"modelRounds":1,"toolCalls":0,"toolSuccesses":0,"toolErrors":0,"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}"""
        val ev1 = """{"eventSeq":1,"eventId":"ev_00000000000000000001","persistedAt":1735560001,"event":{"type":"agent","data":{"identity":$identity,"sequence":1,"occurredAt":1735560001,"payload":{"type":"metricsUpdated","data":$metrics}}}}"""
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                requests.add(request)
                return when (request.requestUrl?.encodedPath) {
                    "/v1/sessions/demo-session/history" -> ok("""{"historyGeneration":3,"data":[]}""")
                    "/v1/sessions/demo-session/active-turn" -> ok("""{"historyGeneration":3,"lastCompletedEventSeq":0,"activeTurn":{"identity":$identity,"state":"running","messages":[],"lastEventSeq":0,"lastSequence":0,"lastEventId":"ev_00000000000000000000"}}""")
                    "/v1/sessions/demo-session/events" -> MockResponse()
                        .setHeader("Content-Type", "text/event-stream")
                        .setBody("event: timeline/metrics/updated\nid: ev_00000000000000000001\ndata: $ev1\n\n")
                    "/v1/auth/logout" -> ok("""{"success":true}""")
                    else -> MockResponse().setResponseCode(404)
                }
            }
        }

        val (code, out) = S3ConformanceAdapter.run(
            origin = originUrl(),
            scenario = "target-isolation-and-logout",
            inputJson = baseInput(),
            timeoutMs = 5000,
        )
        assertEquals(0, code, "Unexpected adapter output: $out")
        assertEquals("ok", out.string("status"))
        assertEquals(JsonPrimitive(true), out["lateReplyDiscarded"])
        assertFalse(out.toString().contains(token))
        val product = requests.filter { it.requestUrl!!.encodedPath.startsWith("/v1/sessions/") }
        assertTrue(product.isNotEmpty())
        assertTrue(product.all { it.getHeader("x-talos-computer") == "computer-a" })
        val logoutIndex = requests.indexOfFirst { it.requestUrl!!.encodedPath == "/v1/auth/logout" }
        assertTrue(logoutIndex >= 0)
        assertTrue(requests.drop(logoutIndex + 1).none { it.requestUrl!!.encodedPath.startsWith("/v1/sessions/") })
    }

    @Test
    fun historyAndTimelineResumePassesAgainstP9TimelineEvents() {
        startLoopback()
        val sseAttempts = AtomicInteger(0)
        val requests = CopyOnWriteArrayList<RecordedRequest>()
        val identity = """{"sessionId":"demo-session","turnId":"demo-turn"}"""
        val msg = """{"messageId":"m","role":"agent","turnId":"demo-turn","blocks":[{"blockId":"b","content":{"type":"assistantText","data":{"text":"A"}}}]}"""
        fun record(seq: Int, text: String): String {
            val id = "ev_%020d".format(seq)
            val data = """{"messageId":"m","blockId":"b","delta":{"type":"text","data":"$text"}}"""
            val agent = """{"identity":$identity,"payload":{"type":"messageBlockDelta","data":$data}}"""
            return """{"eventSeq":$seq,"eventId":"$id","event":{"type":"agent","data":$agent}}"""
        }

        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                requests.add(request)
                return when (request.requestUrl?.encodedPath) {
                    "/v1/sessions/demo-session/history" ->
                        if (sseAttempts.get() < 2) ok("""{"historyGeneration":3,"data":[],"lastStableEventId":"ev_00000000000000000000"}""")
                        else ok("""{"historyGeneration":3,"lastStableEventId":"ev_00000000000000000003","data":[{"identity":$identity,"completedEventSeq":3,"result":{"status":"completed","result":{"messages":[$msg]}}}]}""")
                    "/v1/sessions/demo-session/active-turn" ->
                        if (sseAttempts.get() < 2) ok("""{"historyGeneration":3,"lastCompletedEventSeq":0,"activeTurn":{"identity":$identity,"state":"running","messages":[$msg],"lastEventSeq":1,"lastEventId":"ev_00000000000000000001"}}""")
                        else ok("""{"historyGeneration":3,"lastCompletedEventSeq":3,"activeTurn":null}""")
                    "/v1/sessions/demo-session/events" -> {
                        val attempt = sseAttempts.incrementAndGet()
                        if (attempt == 1) {
                            MockResponse().setHeader("Content-Type", "text/event-stream")
                                .setBody("event: timeline/agent\ndata: ${record(1, "1")}\n\n")
                        } else {
                            MockResponse().setHeader("Content-Type", "text/event-stream")
                                .setBody("event: timeline/agent\ndata: ${record(3, "3")}\n\nevent: session/activeTurnChanged\ndata: {}\n\n")
                        }
                    }
                    "/v1/sessions/demo-session/timeline/recovery" ->
                        ok("""{"replay":{"events":[${record(1, "1")},${record(2, "2")}],"nextCursor":null}}""")
                    else -> MockResponse().setResponseCode(404)
                }
            }
        }

        val (code, out) = S3ConformanceAdapter.run(
            origin = originUrl(),
            scenario = "history-and-timeline-resume",
            inputJson = baseInput(),
            timeoutMs = 5000,
        )
        assertEquals(0, code, "Unexpected adapter output: $out")
        assertEquals("ok", out.string("status"))
        assertEquals(
            JsonArray(
                listOf(
                    JsonPrimitive("ev_00000000000000000001"),
                    JsonPrimitive("ev_00000000000000000002"),
                    JsonPrimitive("ev_00000000000000000003"),
                ),
            ),
            out["receivedEventIds"],
        )
        assertTrue(requests.any {
            it.requestUrl?.encodedPath == "/v1/sessions/demo-session/timeline/recovery" &&
                it.requestUrl?.queryParameter("after_event_id") == "ev_00000000000000000001"
        })
        assertTrue(requests.any {
            it.requestUrl?.encodedPath == "/v1/sessions/demo-session/events" &&
                it.requestUrl?.queryParameter("after_event_id") == "ev_00000000000000000002"
        })
    }

    @Test
    fun writeUncertainReconcileNeverDuplicatesStart() {
        startLoopback()
        val starts = AtomicInteger(0)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse = when (request.requestUrl?.encodedPath) {
                "/v1/turns/start" -> {
                    starts.incrementAndGet()
                    MockResponse().setChunkedBody("x".repeat(65536), 8)
                        .setSocketPolicy(SocketPolicy.DISCONNECT_DURING_RESPONSE_BODY)
                }
                "/v1/sessions/demo-session/active-turn" ->
                    ok("""{"historyGeneration":3,"lastCompletedEventSeq":1,"activeTurn":{"sessionId":"demo-session","turnId":"demo-turn","clientRequestId":"req-s3-1"}}""")
                else -> MockResponse().setResponseCode(404)
            }
        }

        val (code, out) = S3ConformanceAdapter.run(
            origin = originUrl(),
            scenario = "write-uncertain-reconcile",
            inputJson = baseInput(),
            timeoutMs = 5000,
        )
        assertEquals(0, code, "Unexpected adapter output: $out")
        assertEquals("ok", out.string("status"))
        assertEquals(JsonPrimitive(true), out["writeUncertain"])
        assertEquals("demo-turn", out.string("reconciledTurnId"))
        assertEquals(1, starts.get())
    }

    @Test
    fun previewCancelClosesLeaseOnSameComputerScope() {
        val reading = kotlinx.coroutines.CompletableDeferred<Unit>()
        startLoopback()
        val requests = CopyOnWriteArrayList<RecordedRequest>()
        val payload = "Talos preview payload 0123456789abcdef".toByteArray()
        val meta = """{"name":"report.txt","mimeType":"text/plain","sizeBytes":${payload.size}}"""
        val firstChunk = payload.copyOfRange(0, 16)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                requests.add(request)
                return when (request.requestUrl?.encodedPath) {
                    "/v1/files/demo-file" -> ok("""{"file":{"fileId":"demo-file","originalFilename":"report.txt","mimeType":"text/plain","sizeBytes":${payload.size},"scope":{"type":"personal"}}}""")
                    "/v1/file-previews" -> ok("""{"previewId":"demo-preview-1","entryPath":"report.txt","expiresAt":1893456000,"metadata":$meta}""")
                    "/v1/file-previews/read" -> {
                        val reqBody = request.body.readUtf8()
                        if (reqBody.contains("\"offset\":0")) {
                            ok("""{"offset":0,"dataBase64":"${Base64.getEncoder().encodeToString(firstChunk)}","metadata":$meta}""")
                        } else {
                            reading.complete(Unit)
                            ok("""{"offset":16,"dataBase64":"${Base64.getEncoder().encodeToString(payload.copyOfRange(16, payload.size))}","metadata":$meta}""")
                                .setHeadersDelay(2, java.util.concurrent.TimeUnit.SECONDS)
                        }
                    }
                    "/v1/file-previews/close" -> ok("""{"closed":true}""")
                    else -> MockResponse().setResponseCode(404)
                }
            }
        }

        val (code, out) = S3ConformanceAdapter.run(
            origin = originUrl(),
            scenario = "preview-cancel-and-range",
            awaitPreviewRead = { reading.await() },
            inputJson = baseInput(),
            timeoutMs = 5000,
        )
        assertEquals(0, code, "Unexpected adapter output: $out")
        assertEquals("ok", out.string("status"))
        assertEquals(JsonPrimitive(true), out["previewClosed"])
        assertTrue(requests.any { it.requestUrl?.encodedPath == "/v1/file-previews/close" })
        assertTrue(requests.all { it.getHeader("x-talos-computer") == "computer-a" })
    }

    @Test
    fun unsupportedCapabilitiesFailsBeforeProductDispatch() {
        startLoopback()
        val requests = CopyOnWriteArrayList<RecordedRequest>()
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                requests.add(request)
                return when (request.requestUrl?.encodedPath) {
                    "/health" -> MockResponse().setBody(
                        """{"service":"talos-connections","status":"healthy","auth_enabled":true,"cloud_auth_url":"https://cloud.talos.love"}""",
                    )
                    "/v1/capabilities" -> ok("""{"relay":false,"sessionArtifacts":false,"swarm":false}""")
                    else -> MockResponse().setResponseCode(404)
                }
            }
        }

        val (code, out) = S3ConformanceAdapter.run(
            origin = originUrl(),
            scenario = "unsupported-method-or-version",
            inputJson = baseInput(),
            timeoutMs = 5000,
        )
        assertEquals(0, code, "Unexpected adapter output: $out")
        assertEquals("error", out.string("status"))
        assertEquals("UNAVAILABLE", out.string("errorCode"))
        assertTrue(requests.any { it.requestUrl?.encodedPath == "/v1/capabilities" })
        assertTrue(requests.none { it.requestUrl!!.encodedPath.startsWith("/v1/sessions/") })
    }

    @Test
    fun snapshotPreservesLegacy16ArgPositionalConstructorAndComponent16() {
        val snapshot = Snapshot(
            emptyList(),
            "turn-1",
            false,
            false,
            false,
            setOf("turn-0"),
            false,
            null,
            3L,
            null,
            emptyList(),
            false,
            false,
            null,
            7L,
            true,
        )
        assertEquals(true, snapshot.pendingUserAction)
        assertEquals(true, snapshot.component16())
        assertEquals(null, snapshot.lastEventId)
    }
}

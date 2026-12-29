package love.talos.sdk

import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import java.util.concurrent.TimeUnit
import kotlin.test.*

class ContractTest {
    private val server = MockWebServer()
    private val api = Connections(server.url("/"))
    private val credential = Credential("actor", "Alex", "token")
    private val gateway = api.gateway(credential, "demo-mac")
    private val user = """{"user_id":"actor","username":"Alex","disabled":false}"""
    private val identity = """{"sessionId":"demo-session","turnId":"demo-turn"}"""
    private val idle = """{"historyGeneration":3,"lastCompletedEventSeq":0,"activeTurn":null}"""

    @AfterTest
    fun close() = server.shutdown()

    private fun fixture(name: String): String {
        val text = checkNotNull(javaClass.getResource("/cases.json")).readText()
        val row = Json.parseToJsonElement(text).jsonArray.single { it.jsonObject.string("case") == name }
        return row.jsonObject["value"].toString()
    }

    private fun success(data: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$data}"""))
    }

    private fun request() = checkNotNull(server.takeRequest(2, TimeUnit.SECONDS))

    private fun stream(body: String) {
        server.enqueue(
            MockResponse().setHeader("Content-Type", "text/event-stream; charset=utf-8")
                .setChunkedBody(body, 3),
        )
    }

    @Test
    fun cancelledTurnIsNotReportedAsAnExecutionFailure() {
        for (code in listOf("cancelled", "providerError")) {
            val history = decode<History>(
                """{"historyGeneration":3,"data":[{"identity":$identity,"completedEventSeq":4,
                    "result":{"status":"failed","result":{"messages":[],"failure":{"error":{"code":"$code"}}}}}]}""",
            )
            val snapshot = checkNotNull(Projection.combine("demo-session", history, decode<Current>(idle))).snapshot()
            assertEquals(code == "cancelled", snapshot.interrupted)
            assertEquals(code != "cancelled", snapshot.lastTurnFailed)
            assertEquals(setOf("demo-turn"), snapshot.completedTurnIds)
        }
    }

    @Test
    fun loginVerifiesIdentityBeforeDiscoveringComputers() = runBlocking {
        server.enqueue(MockResponse().setBody(
            """{"service":"talos-connections","status":"healthy","auth_enabled":true,"cloud_auth_url":"https://cloud.talos.love"}""",
        ))
        success("""{"relay":true}""")
        api.checkService()
        assertEquals("/health", request().path)
        assertEquals("/v1/capabilities", request().path)
        success(
            """{"login_id":"x+y","user_code":"ABCD","login_url":"https://cloud.talos.love/authorize","interval_ms":1200,"expires_at_ms":1800000000000}""",
        )
        val attempt = api.startLogin()
        assertEquals(1_800_000_000_000L, attempt.expiresAtMs)
        assertEquals(1200L, attempt.intervalMs)
        val start = request()
        assertEquals("/v1/auth/login/start", start.path)
        assertNull(start.getHeader("Authorization"))
        assertEquals("web", decode<JsonObject>(start.body.readUtf8()).string("client_kind"))
        success("""{"status":"pending","interval_ms":2000}""")
        assertEquals(LoginResult.Pending(2000), api.pollLogin(attempt.loginId))
        assertEquals("/v1/auth/login/status?login_id=x%2By", request().path)
        success("""{"status":"authenticated","access_token":"token","token_type":"bearer","user":$user}""")
        val result = assertIs<LoginResult.Authenticated>(api.pollLogin(attempt.loginId))
        assertNull(request().getHeader("Authorization"))
        success("""{"user":$user}""")
        val account = api.verify(result.credential)
        assertEquals("actor", account.userId)
        assertEquals("/v1/user", request().path)
        val node = """{"nodeId":"demo-mac","ownerUserId":"actor","displayName":"Laptop","available":false}"""
        success("""{"data":[$node],"nextCursor":"a+"}""")
        success("""{"data":[$node]}""")
        assertEquals(listOf(Computer("demo-mac", "Laptop", false)), api.computers(account))
        val first = request()
        assertEquals("Bearer token", first.getHeader("Authorization"))
        assertNull(first.getHeader("x-talos-computer"))
        assertEquals("/v1/computers?cursor=a%2B", request().path)
        success("""{"success":true}""")
        api.logout(account)
        val logout = request()
        assertEquals("/v1/auth/logout", logout.path)
        assertEquals("POST", logout.method)
    }

    @Test
    fun loginUrlAndRedirectsCannotSelectAnUntrustedHost() = runBlocking {
        success(
            """{"login_id":"a","user_code":"b","login_url":"https://cloud.talos.love@invalid.test/","interval_ms":1,"expires_at_ms":100}""",
        )
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { api.startLogin() }.reason)
        server.enqueue(MockResponse().setResponseCode(302).setHeader("Location", server.url("/redirect")))
        assertFailsWith<TalosException> { api.verify(credential) }
        assertEquals(2, server.requestCount)
    }

    @Test
    fun statusFailureAndServerErrorRemainDistinctFromAuthentication() = runBlocking {
        success("""{"status":"expired"}""")
        success("""{"status":"denied"}""")
        success("""{"status":"pending","interval_ms":0}""")
        assertEquals(LoginResult.Expired, api.pollLogin("login"))
        assertEquals(LoginResult.Denied, api.pollLogin("login"))
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { api.pollLogin("login") }.reason)
        server.enqueue(MockResponse().setBody(
            """{"status":"error","error":{"code":"permissionDenied","message":"private content"}}""",
        ))
        val error = assertFailsWith<TalosException> { api.verify(credential) }
        assertEquals(FORBIDDEN, error.reason)
        assertEquals("permissionDenied", error.code)
        assertFalse(error.toString().contains("private content"))
    }

    @Test
    fun authenticatedReadRetriesOnceWithSameActorOnly() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(401))
        success("""{"user":$user}""")
        val row = """{"id":"s","userId":"actor","nodeId":"demo-mac","title":"hi","lastActivity":50,"hasActiveTurn":true,"providerKind":"kernel"}"""
        val bound = row.dropLast(1) + ""","boundAgentId":"a"}"""
        success("""{"sessions":[$row,$bound],"nextCursor":"next"}""")
        val page = gateway.recent()
        assertEquals("next", page.nextCursor)
        assertTrue(page.sessions.single().hasActiveTurn)
        val initial = request()
        assertEquals("demo-mac", initial.getHeader("x-talos-computer"))
        assertEquals("demo-mac", initial.requestUrl?.queryParameter("nodeId"))
        assertEquals("true", initial.requestUrl?.queryParameter("withoutProject"))
        assertNull(request().getHeader("x-talos-computer"))
        assertEquals(initial.path, request().path)
        server.enqueue(MockResponse().setResponseCode(401))
        success("""{"user":${user.replace("actor", "other")}}""")
        assertEquals(UNAUTHORIZED, assertFailsWith<TalosException> { gateway.recent() }.reason)
        assertEquals(5, server.requestCount)
        success("""{"sessions":[${row.replace("demo-mac", "elsewhere")}] }""")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.recent() }.reason)
    }

    @Test
    fun admissionPreservesBodyAndProviderBindingAndNeverRetriesAWrite() = runBlocking {
        val ack = fixture("accepted-is-not-completed")
        var original: String? = null
        for (newSession in listOf(true, true, false)) {
            success(ack)
            val admission = gateway.send("demo-session", "demo-admission-1", " hello ", newSession)
            assertEquals(Admission("demo-turn", AdmissionStatus.ACCEPTED), admission)
            val start = request()
            assertEquals("/v1/turns/start", start.path)
            assertEquals("demo-mac", start.getHeader("x-talos-computer"))
            val text = start.body.readUtf8()
            val body = decode<JsonObject>(text)
            assertEquals(start.getHeader("idempotency-key"), body.required("clientRequestId"))
            assertEquals("demo-mac", body.required("nodeId"))
            assertEquals(JsonNull, body["modelSelection"])
            assertEquals(JsonNull, body["userPermissionMode"])
            val part = body.obj("input").getValue("content").jsonArray.single().jsonObject
            assertEquals(" hello ", part.string("text"))
            if (newSession) {
                assertEquals("kernel", body.required("providerKind"))
                if (original != null) assertEquals(original, text)
                original = text
            } else assertFalse("providerKind" in body)
        }
        server.enqueue(MockResponse().setResponseCode(401))
        assertEquals(UNAUTHORIZED, assertFailsWith<TalosException> { gateway.send("s", "k", "a", true) }.reason)
        assertEquals(4, server.requestCount)
        server.enqueue(MockResponse().setResponseCode(503).setHeader("Retry-After", "0"))
        success(ack)
        assertEquals(UNAVAILABLE, assertFailsWith<TalosException> {
            gateway.send("demo-session", "demo-admission-1", " hello ", true)
        }.reason)
        assertEquals(5, server.requestCount)
    }

    @Test
    fun interruptChecksTheExactTurnAndPreservesUnconfirmedCleanup() = runBlocking {
        success("""{"identity":$identity,"outcome":{"type":"cleanupUnconfirmed"}}""")
        assertEquals(StopOutcome.CLEANUP_UNCONFIRMED, gateway.stop("demo-session", "demo-turn"))
        val stop = request()
        assertEquals("/v1/turns/interrupt", stop.path)
        assertEquals(decode<JsonObject>(identity), decode<JsonObject>(stop.body.readUtf8()).obj("identity"))
        success("""{"identity":$identity,"outcome":{"type":"completed"}}""")
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.stop("demo-session", "other") }.reason)
    }

    @Test
    fun snapshotRetriesRacingGenerationsAndRejectsAnotherSession() = runBlocking {
        success(fixture("empty-history"))
        success(idle.replace("Generation\":3", "Generation\":2"))
        success(fixture("empty-history"))
        success(idle)
        assertTrue(gateway.snapshot("demo-session").messages.isEmpty())
        assertEquals(4, server.requestCount)
        success(fixture("empty-history"))
        success(running)
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.snapshot("other") }.reason)
    }

    private fun message(text: String) = """
        {"messageId":"m","role":"agent","turnId":"demo-turn","blocks":[
          {"blockId":"hidden","content":{"type":"reasoning","data":{"text":"hidden"}}},
          {"blockId":"b","content":{"type":"assistantText","data":{"text":"$text"}}}
        ]}
    """.trimIndent()

    private val running get() = """
        {"historyGeneration":3,"lastCompletedEventSeq":0,"activeTurn":{
          "identity":$identity,"state":"running","messages":[${message("A")}],"lastEventSeq":1,"lastEventId":"opaque+1"}}
    """.trimIndent()

    private fun record(seq: Int, text: String): String {
        val data = """{"messageId":"m","blockId":"b","delta":{"type":"text","data":"$text"}}"""
        val agent = """{"identity":$identity,"payload":{"type":"messageBlockDelta","data":$data}}"""
        return """{"eventSeq":$seq,"eventId":"id$seq","event":{"type":"agent","data":$agent}}"""
    }

    private val emptyTurn get() = """
        {"identity":{"sessionId":"demo-session","turnId":"earlier"},"completedEventSeq":1,
         "result":{"status":"completed","result":{"messages":[]}}}
    """.trimIndent()

    @Test
    fun completedTurnWithoutMessagesSurvivesLiveTextAndTerminalRefresh() = runBlocking {
        success("""{"historyGeneration":3,"lastStableEventId":"prior","data":[$emptyTurn]}""")
        success(running.replace("lastCompletedEventSeq\":0", "lastCompletedEventSeq\":1")
            .replace("lastEventSeq\":1", "lastEventSeq\":2"))
        stream("event: timeline/agent\ndata: ${record(3, "B")}\n\nevent: session/activeTurnChanged\ndata: {}\n\n")
        finish(earlier = true)
        val snapshots = gateway.observe("demo-session").toList()
        assertEquals(listOf("A", "AB", "Final"), snapshots.map { it.messages.single().text })
        assertEquals(setOf("earlier"), snapshots.first().completedTurnIds)
        assertEquals(setOf("earlier"), snapshots[1].completedTurnIds)
        assertEquals(setOf("earlier", "demo-turn"), snapshots.last().completedTurnIds)
    }

    private fun finish(earlier: Boolean = false) {
        success("""
            {"historyGeneration":3,"lastStableEventId":"end","data":[
              ${if (earlier) "$emptyTurn," else ""}
              {"identity":$identity,"completedEventSeq":6,"result":{"status":"completed","result":{"messages":[${message("Final")}]}}}
            ]}
        """.trimIndent())
        success(idle.replace("Seq\":0", "Seq\":6"))
    }

    @Test
    fun incrementalEventsDeduplicateAndRecoverMissingPagesBeforeReconnecting() = runBlocking {
        success(fixture("empty-history"))
        success(running)
        val change = record(2, "好").replace(",\"eventId\"", ",\r\ndata: \"eventId\"")
        val frame = "event: timeline/agent\r\ndata: $change\r\n\r\n"
        stream(": keepalive\r\n\r\n$frame${frame}event: timeline/agent\ndata: ${record(4, "D")}\n\n")
        success("""{"replay":{"events":[${record(3, "C")}],"nextCursor":"page+"}}""")
        success("""{"replay":{"events":[${record(4, "D")}],"nextCursor":null}}""")
        stream("event: session/activeTurnChanged\ndata: {}\n\n")
        finish()
        val snapshots = gateway.observe("demo-session").toList()
        assertEquals(listOf("A", "A好", "A好CD", "Final"), snapshots.map { it.messages.single().text })
        assertNull(snapshots.last().activeTurnId)
        assertEquals("desc", request().requestUrl?.queryParameter("sort"))
        assertEquals("/v1/sessions/demo-session/active-turn", request().path)
        val sse = request()
        assertEquals("text/event-stream", sse.getHeader("Accept"))
        assertEquals("demo-mac", sse.getHeader("x-talos-computer"))
        assertEquals("opaque+1", sse.requestUrl?.queryParameter("after_event_id"))
        assertEquals("id2", request().requestUrl?.queryParameter("after_event_id"))
        assertEquals("page+", request().requestUrl?.queryParameter("after_event_id"))
        assertEquals("id4", request().requestUrl?.queryParameter("after_event_id"))
    }

    @Test
    fun expiredCursorRebuildsWithoutSendingTheRejectedOffsetAgain() = runBlocking {
        success(fixture("empty-history"))
        success(running)
        server.enqueue(MockResponse().setResponseCode(400).setBody(
            """{"status":"error","error":{"code":"eventCursorExpired"}}""",
        ))
        success(fixture("empty-history"))
        success(running)
        stream("event: session/activeTurnChanged\ndata: {}\n\n")
        finish()
        val snapshots = gateway.observe("demo-session").toList()
        assertEquals(listOf("A", "Final"), snapshots.map { it.messages.single().text })
        repeat(5) { request() }
        assertNull(request().requestUrl?.queryParameter("after_event_id"))
    }

    @Test
    fun doneAloneDoesNotCompleteATurn() = runBlocking {
        success(fixture("empty-history"))
        success(running)
        stream("data: [DONE]\n\n")
        server.enqueue(MockResponse().setResponseCode(403).setBody("private content"))
        val error = assertFailsWith<TalosException> { gateway.observe("demo-session").toList() }
        assertEquals(FORBIDDEN, error.reason)
        assertFalse(error.toString().contains("private content"))
    }
}

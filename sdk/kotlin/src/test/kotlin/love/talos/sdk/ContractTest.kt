package love.talos.sdk

import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import love.talos.sdk.generated.CloudLoginClientKind
import love.talos.sdk.generated.CloudLoginStartRequest
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import java.util.concurrent.TimeUnit
import java.security.KeyPairGenerator
import java.security.MessageDigest
import java.security.Signature
import java.util.Base64
import kotlin.test.*

class ContractTest {
    private val server = MockWebServer()
    private val api = Connections(server.url("/"))
    private val mobileLogin = CloudLoginStartRequest(CloudLoginClientKind.mobile, "Talos Android")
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
        for (code in listOf("cancelled", "providerError", "unsupportedAttachment")) {
            val history = decode<History>(
                """{"historyGeneration":3,"data":[{"identity":$identity,"completedEventSeq":4,
                    "result":{"status":"failed","result":{"messages":[],"failure":{"error":{"code":"$code"}}}}}]}""",
            )
            val snapshot = checkNotNull(Projection.combine("demo-session", history, decode<Current>(idle))).snapshot()
            assertEquals(code, snapshot.messages.last().activity?.failureCode)
            assertEquals(code == "cancelled", snapshot.interrupted)
            assertEquals(code != "cancelled", snapshot.lastTurnFailed)
            assertEquals(setOf("demo-turn"), snapshot.completedTurnIds)
        }
    }

    @Test
    fun rejectedMobileLoginIsNotRetried() = runBlocking {
        server.enqueue(MockResponse().setResponseCode(400))
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { api.startLogin(mobileLogin) }.reason)
        assertEquals(1, server.requestCount)
    }

    @Test
    fun loginVerifiesIdentityBeforeDiscoveringComputers() = runBlocking {
        repeat(2) {
            server.enqueue(MockResponse().setBody(
                """{"service":"talos-connections","status":"healthy","auth_enabled":true,"cloud_auth_url":"https://cloud.talos.love"}""",
            ))
            success("""{"relay":true,"computerRoutes":{"versions":[1]}}""")
            api.checkService()
            val health = request()
            assertEquals("/health", health.path)
            assertEquals(0, health.sequenceNumber)
            assertEquals("/v1/capabilities", request().path)
        }
        success(
            """{"login_id":"x+y","user_code":"ABCD","login_url":"https://cloud.talos.love/authorize","interval_ms":1200,"expires_at_ms":1800000000000}""",
        )
        val attempt = api.startLogin(mobileLogin)
        assertEquals(1_800_000_000_000L, attempt.expiresAtMs)
        assertEquals(1200L, attempt.intervalMs)
        val start = request()
        assertEquals("/v1/auth/login/start", start.path)
        assertNull(start.getHeader("Authorization"))
        assertNull(start.getHeader("x-talos-computer"))
        val identity = decode<JsonObject>(start.body.readUtf8())
        assertEquals("mobile", identity.string("client_kind"))
        assertEquals("Talos Android", identity.string("client_name"))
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
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { api.startLogin(mobileLogin) }.reason)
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
    fun waitingStatusChecksSessionIdentityAndIgnoresCancellingTurns() = runBlocking {
        val turn = """{"identity":$identity,"state":"waitingForInput","cancellationRequested":false}"""
        success("""{"activeTurn":$turn}""")
        assertTrue(gateway.waitingForInput("demo-session"))
        success(running)
        assertEquals(TurnPreview.RUNNING, gateway.turnPreview("demo-session"))
        val cancelling = running.replace(""""state":"running"""",
            """"state":"waitingForInput","cancellationRequested":true,"pendingInput":{"type":"userAction"}""")
        success(cancelling)
        assertEquals(TurnPreview.CANCELLING, gateway.turnPreview("demo-session"))
        val snapshot = assertNotNull(Projection.combine("demo-session", History(3, emptyList()), decode(cancelling))).snapshot()
        assertTrue(snapshot.cancelling)
        assertFalse(snapshot.waitingForInput || snapshot.pendingUserAction)
        success(idle)
        assertEquals(TurnPreview.IDLE, gateway.turnPreview("demo-session"))
        assertEquals("/v1/sessions/demo-session/active-turn", request().path)
        success("""{"activeTurn":$turn}""".replace("false", "true"))
        assertFalse(gateway.waitingForInput("demo-session"))
        success("""{"activeTurn":$turn}""")
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.waitingForInput("another") }.reason)
    }

    @Test
    fun recentAndProjectSessionsPreserveAndCheckTheirScope() = runBlocking {
        val row = """{"id":"s","userId":"actor","nodeId":"demo-mac","projectId":"p+","title":"plan",
            "lastActivity":1,"hasActiveTurn":false,"providerKind":"kernel"}"""
        success("""{"sessions":[$row]}""")
        assertEquals("p+", gateway.allRecent().sessions.single().projectId)
        val all = request().requestUrl!!
        assertNull(all.queryParameter("withoutProject"))
        assertNull(all.queryParameter("projectId"))
        success("""{"sessions":[$row]}""")
        assertEquals("s", gateway.projectSessions("p+", "a+").sessions.single().id)
        val page = request().requestUrl!!
        assertEquals("a+", page.queryParameter("after"))
        assertEquals("p+", page.queryParameter("projectId"))
        assertNull(page.queryParameter("withoutProject"))
        success("""{"sessions":[$row]}""")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.projectSessions("other") }.reason)
    }

    @Test
    fun projectsUseReadableHostDirectoriesAndValidateMutationResponses() = runBlocking {
        val row = """{"project_id":"p","nodeId":"demo-mac","name":"Notes","directory":"/Notes","session_count":3}"""
        val project = SessionProject("p", "Notes", "/Notes", 3, true)
        success("""{"projects":[$row]}""")
        assertEquals(listOf(project), gateway.projects())
        assertEquals("/v1/projects?nodeId=demo-mac", request().path)
        success("""{"directory":{"path":"/","readable":true,"parent":"/","entries":[
            {"path":"/Notes","readable":true,"hidden":false},{"path":"/Notes","readable":true,"hidden":false},
            {"path":"/private","readable":false,"hidden":false},{"path":"/.config","readable":true,"hidden":true}]}}""")
        assertEquals(ProjectDirectory("/", null, listOf("/Notes")), gateway.directory())
        assertEquals("/v1/fs/directory?nodeId=demo-mac", request().path)
        success("""{"directory":{"path":"/private","readable":false}}""")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.directory("/private") }.reason)
        assertEquals("/private", request().requestUrl?.queryParameter("path"))
        success("""{"project":$row}""")
        assertEquals(project, gateway.createProject("Notes", "/Notes"))
        val create = request()
        assertEquals("POST", create.method)
        assertEquals("/v1/projects", create.path)
        assertEquals("/Notes", decode<JsonObject>(create.body.readUtf8()).required("directory"))
        success("""{"project":$row}""")
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.renameProject("other", "Notes") }.reason)
        val rename = request()
        assertEquals("PATCH", rename.method)
        assertEquals("/v1/projects/other", rename.path)
        assertEquals("Notes", decode<JsonObject>(rename.body.readUtf8()).required("name"))
        success("""{"projects":[${row.replace("demo-mac", "other")}]}""")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.projects() }.reason)
        success("""{"projects":[$row,$row]}""")
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.projects() }.reason)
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
        val target = identity.replace("demo-turn", "request-id")
        success("""{"identity":$target,"outcome":{"type":"cancelled"}}""")
        assertEquals(StopOutcome.CANCELLED, gateway.interruptRequest("demo-session", "request-id"))
        assertEquals(decode<JsonObject>(target), decode<JsonObject>(request().body.readUtf8()).obj("identity"))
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
              {"identity":$identity,"completedAt":123,"completedEventSeq":6,"result":{"status":"completed","result":{"messages":[${message("Final")}]}}}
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
        assertEquals(listOf("A", "A好", "A好CD", "Final"), snapshots.filterNot { it.reconnecting }.map { it.messages.single().text })
        assertEquals("A好", snapshots.single { it.reconnecting }.messages.single().text)
        assertNull(snapshots.last().primaryCompletion)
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
    fun primaryKeepsListeningAndAnOlderRequestCanFinishDuringAnotherTurn() = runBlocking {
        success(fixture("empty-history"))
        success(idle)
        fun notice(seq: Int, kind: String, text: String) = """
            {"eventSeq":$seq,"eventId":"e$seq","event":{"type":"systemNotice","data":{
            "identity":{"sessionId":"demo-session","turnId":"t$seq"},
            "notice":{"content":{"type":"primaryOutcome","data":{"kind":"$kind","requestId":"r","text":"$text"}}}}}}
        """.trimIndent().replace("\n", "")
        fun completed(seq: Int, record: String) = """
            {"identity":{"sessionId":"demo-session","turnId":"t$seq"},"completedAt":123,"completedEventSeq":$seq,
            "result":{"status":"completed","result":{"messages":[]}},"notices":[$record]}
        """
        val ack = notice(1, "handoff", "Accepted")
        val result = notice(2, "reply", "Done")
        val first = completed(1, ack)
        val second = completed(2, result)
        // A clean idle EOF must not turn the send button into a retry indicator.
        stream("event: subscription/terminated\ndata: {\"reason\":\"completed\",\"message\":\"Done\"}\n\n")
        success(fixture("empty-history"))
        success(idle)
        stream("event: timeline/systemNotice\ndata: $ack\n\n")
        success("""{"historyGeneration":3,"lastStableEventId":"e1","data":[$first]}""")
        success("""{"historyGeneration":3,"lastCompletedEventSeq":1}""")
        stream("event: timeline/systemNotice\ndata: $result\n\n")
        success("""{"historyGeneration":3,"lastStableEventId":"e2","data":[$second,$first]}""")
        success("""{"historyGeneration":3,"lastCompletedEventSeq":2,"activeTurn":{"identity":$identity,
            "state":"running","lastEventSeq":1,"lastEventId":"e1","messages":[],"lastSequence":0}}""")
        stream("event: session/activeTurnChanged\ndata: {}\n\n")
        finish()
        val states = gateway.observePrimary("demo-session").take(3).toList()
        val events = generateSequence { request() }.take(3).first { it.requestUrl?.encodedPath?.endsWith("/events") == true }
        assertEquals("false", events.requestUrl?.queryParameter("close_when_idle"))
        assertTrue(states.none { it.reconnecting })
        assertNull(states[1].activeTurnId)
        assertNull(states[1].primaryCompletion)
        val latest = states.last()
        assertEquals("demo-turn", latest.activeTurnId)
        assertEquals(2L, latest.lastEventSeq)
        assertEquals(listOf("Accepted", "Done"), latest.teamReceipts.map { it.text })
        assertEquals(listOf("primary-outcome:t1:1", "primary-outcome:t2:2"), latest.teamReceipts.map { it.messageId })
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

    private val file = """{"file":{"fileId":"f","originalFilename":"文档.md","mimeType":"text/markdown",
        "scope":{"type":"project","projectId":"p"},"sizeBytes":3}}"""

    @Test
    fun attachmentOnlyTurnUsesScopedReferencesThroughUploadDraftAndHistory() = runBlocking {
        success(file)
        val uploaded = gateway.uploadAttachment("文档.md", "abc".toByteArray(), "p")
        val form = request()
        assertEquals("/v1/files", form.path)
        assertEquals("demo-mac", form.getHeader("x-talos-computer"))
        assertEquals("Bearer token", form.getHeader("Authorization"))
        val body = form.body.readUtf8()
        assertTrue(body.contains("""name="metadata""""))
        assertTrue(body.contains(""""scope":{"type":"project","projectId":"p"}"""))
        assertTrue(body.contains(""""filename":"文档.md""""))
        assertTrue(body.contains("""filename="file""""))
        assertTrue(body.contains("abc"))
        val references = decodeAttachments(encodeAttachments(listOf(uploaded)))
        assertEquals(listOf(Attachment("f", "文档.md", "text/markdown", 3, "p")), references)

        success(file)
        success("""{"sessionId":"s","turnId":"t","status":"accepted"}""")
        gateway.send("s", "client", "", true, "p", references)
        assertEquals("/v1/files/f", request().path)
        val input = decode<JsonObject>(request().body.readUtf8()).obj("input")
        assertEquals(Json.parseToJsonElement("""[{"type":"file","fileId":"f"}]"""), input["content"])
        val message = decode<WireMessage>("""{"turnId":"t","messageId":"m","role":"user","blocks":[
            {"blockId":"b","content":{"type":"userContent","data":{"type":"file","fileId":"f"}}}]}""")
        val row = projectTurn("t", listOf(message), Outcome.COMPLETED, null).single()
        assertEquals(listOf(Attachment("f")), row.attachments)
        assertEquals("", row.text)
    }

    @Test
    fun previewChecksScopeReadsShortChunksAndClosesAfterInvalidOffsets() = runBlocking {
        assertFailsWith<TalosException> { gateway.uploadAttachment("../file", byteArrayOf(1)) }
        success(file)
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.attachment("f", "other") }.reason)
        assertEquals("/v1/files/f", request().path)
        val metadata = """{"mimeType":"text/markdown","name":"文档.md","sizeBytes":3}"""
        for (offset in listOf(1, 0)) {
            success(file)
            success("""{"previewId":"view","entryPath":"文档.md","expiresAt":4102444800,"metadata":$metadata}""")
            success("""{"metadata":$metadata,"offset":0,"dataBase64":"YQ=="}""")
            success("""{"metadata":$metadata,"offset":$offset,"dataBase64":"YmM="}""")
            success("""{"closed":true}""")
            if (offset == 1) assertEquals("abc", gateway.loadAttachment(Attachment("f"), "p").decodeToString())
            else assertFailsWith<TalosException> { gateway.loadAttachment(Attachment("f"), "p") }
            assertEquals("/v1/files/f", request().path)
            val prepare = request()
            assertEquals("/v1/file-previews", prepare.path)
            assertEquals("demo-mac", decode<JsonObject>(prepare.body.readUtf8()).obj("source").string("nodeId"))
            assertEquals("/v1/file-previews/read", request().path)
            assertEquals(JsonPrimitive(1), decode<JsonObject>(request().body.readUtf8())["offset"])
            assertEquals("/v1/file-previews/close", request().path)
        }
    }

    private val actionInput = """{"type":"userAction","action":{"actionId":"a","callId":"c","state":"pending",
        "params":{"type":"sandboxApproval","params":{"toolName":"Read","reason":"fileSystemAccessOutsideWorkspace",
        "availableDecisions":["deny","allowOnce"],"presentation":{"type":"fileSystem","operation":"read","paths":["/tmp/test"]}}}}}"""

    @Test
    fun approvalRechecksTheExactScopeAndReceiptBeforeResuming() = runBlocking {
        val current = """{"lastCompletedEventSeq":0,"activeTurn":{"identity":$identity,"lastEventId":"offset","lastEventSeq":7,
            "state":"waitingForInput","messages":[],"pendingInput":$actionInput}}"""
        success("""{"data":[]}""")
        success(current)
        val snapshot = gateway.snapshot("demo-session")
        val action = assertNotNull(snapshot.pendingAction)
        assertTrue(snapshot.waitingForInput)
        assertEquals("/tmp/test", (action.request as ActionRequest.Sandbox).content)
        assertFalse(action.allows(Answer.Decide(Decision.CANCEL)))
        assertFalse(action.allows(Answer.Text("allow")))
        request()
        request()
        success(current.replace("/tmp/test", "/tmp/other"))
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.resolve(action, Answer.Decide(Decision.ALLOW))
        }.reason)
        assertEquals("GET", request().method)
        assertEquals(3, server.requestCount)
        success(current)
        success("""{"identity":$identity,"requestId":"r","messageId":"msg_action_a"}""")
        gateway.resolve(action, Answer.Decide(Decision.DENY))
        assertEquals("/v1/sessions/demo-session/active-turn", request().path)
        val post = request()
        assertEquals("/v1/turns/input", post.path)
        val body = decode<JsonObject>(post.body.readUtf8())
        assertEquals("a", body.obj("input").required("actionId"))
        assertEquals("deny", body.obj("input").obj("response").required("response"))
        assertEquals(5, server.requestCount)
    }

    @Test
    fun unknownApprovalAndInvalidAnswersCannotBeSubmitted() {
        fun parse(input: String) = pendingAction("s", "t", decode<JsonObject>(input))
        assertNull(parse(actionInput.replace("allowOnce", "allowAlways")))
        assertNull(parse(actionInput.replace("read", "unknown")))
        val onePath = actionInput.replace("/tmp/test", "one\\ntwo")
        val twoPaths = actionInput.replace("/tmp/test", "one\",\"two")
        assertNotEquals(assertNotNull(parse(onePath)), assertNotNull(parse(twoPaths)))
        val question = assertNotNull(parse("""{"type":"userAction","action":{"actionId":"a","callId":"c","state":"pending",
            "params":{"type":"question","params":{"header":"Choice","question":"Which?","options":[
            {"id":"yes","label":"Yes","description":""}]}}}}"""))
        assertTrue(question.allows(Answer.Select("yes")))
        assertFalse(question.allows(Answer.Select("no")))
        assertTrue(question.allows(Answer.Text("ok")))
        assertFalse(question.allows(Answer.Text("   ")))
        assertFalse(question.allows(Answer.Text("字".repeat(1400))))
        assertFalse(question.allows(Answer.Cancel))
    }

    @Test
    fun projectStartBindsFilesToVerifiedScopeAndContinuationInheritsProject() = runBlocking {
        val image = Attachment("abc", "image.png", "image/png", 3, "p")
        val receipt = """{"sessionId":"demo-session","turnId":"turn","status":"accepted"}"""
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> {
            gateway.send("demo-session", "r1", "", true, "other", listOf(image))
        }.reason)
        assertEquals(0, server.requestCount)
        success("""{"file":{"fileId":"abc","originalFilename":"image.png","mimeType":"image/png","sizeBytes":3,
            "scope":{"type":"project","projectId":"p"}}}""")
        success(receipt)
        gateway.send("demo-session", "r2", "", true, "p", listOf(image))
        assertEquals("/v1/files/abc", request().path)
        val body = decode<JsonObject>(request().body.readUtf8())
        assertEquals("p", body.required("projectId"))
        assertEquals("abc", body.obj("input")["content"]!!.jsonArray.single().jsonObject.required("fileId"))
        success(receipt)
        gateway.send("demo-session", "r3", "follow up", false, "p")
        assertFalse(decode<JsonObject>(request().body.readUtf8()).containsKey("projectId"))
    }

    @Test
    fun sessionFilesVerifyOwnershipAndSeparateSavedArtifactsFromUploads() = runBlocking {
        val session = """{"session":{"id":"s","nodeId":"demo-mac","userId":"actor","projectId":"p"}}"""
        val entry = decode<JsonObject>(file).obj("file")
        success(session)
        success("""{"data":[{"status":"missing"},{"status":"saved","file":$entry,"title":"Notes","createdAt":30}]}""")
        val artifact = gateway.sessionFiles(SessionFileCategory.PUBLISHED, "s", "p").items.single()
        assertEquals("Notes", artifact.title)
        assertEquals(30L, artifact.createdAt)
        assertEquals("/v1/sessions/s?passive=true", request().path)
        assertEquals("/v1/artifacts?sessionId=s&limit=50", request().path)
        success(session)
        val upload = JsonObject(entry + ("createdAt" to JsonPrimitive(10)))
        success("""{"data":[$upload],"nextCursor":"more"}""")
        val page = gateway.sessionFiles(SessionFileCategory.UPLOADS, "s", "p")
        assertEquals("more", page.nextCursor)
        assertEquals(artifact.file, page.items.single().file)
        assertEquals("/v1/sessions/s?passive=true", request().path)
        assertEquals("/v1/files?sessionId=s&attachmentsOnly=true&limit=50", request().path)
        success("""{"data":[],"nextCursor":"more"}""")
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> {
            gateway.sessionFiles(SessionFileCategory.UPLOADS, "s", "p", page.nextCursor)
        }.reason)
        assertEquals("more", request().requestUrl?.queryParameter("cursor"))
        success(session)
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> {
            gateway.sessionFiles(SessionFileCategory.PUBLISHED, "s", "other")
        }.reason)
    }

    @Test
    fun computerPickerKeepsPersonalFilesAndOnlyTheSelectedProject() = runBlocking {
        val project = decode<JsonObject>(file).obj("file")
        val personal = JsonObject(project + mapOf(
            "fileId" to JsonPrimitive("my"),
            "scope" to buildJsonObject { put("type", "personal") },
        ))
        val foreign = JsonObject(project + ("scope" to buildJsonObject {
            put("type", "project")
            put("projectId", "other")
        }))
        val data = """{"data":[$personal,$foreign,$project,$personal],"nextCursor":"more"}"""
        success(data)
        val page = gateway.computerFiles("p")
        assertEquals(listOf("my", "f"), page.files.map { it.id })
        assertEquals("more", page.nextCursor)
        assertEquals("/v1/files?limit=100", request().path)
        success(data)
        assertEquals("my", gateway.computerFiles(null).files.single().id)
        assertEquals("personal", request().requestUrl?.queryParameter("scope"))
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

    private fun testRoutesConfig(
        nativeDeviceSigner: NativeDeviceSigner? = null,
    ) = ComputerRoutesConfig(
        deviceKeyId = "ed25519:test-device",
        hostProofVerifier = HostProofVerifier { _, _, _, _ -> true },
        deviceProofSigner = DeviceProofSigner { "device-proof" },
        requestDeviceProofSigner = RequestDeviceProofSigner { "request-proof" },
        nativeDeviceSigner = nativeDeviceSigner,
    )

    @Test
    fun routeNegotiationFailsClosedOnLegacyRelayAndDistinguishesStandaloneFromRemote() = runBlocking {
        assertFailsWith<TalosRouteException> { TalosClient.production().forComputer(credential, "demo-mac") }
        assertFailsWith<TalosRouteException> { ComputerRouteCapabilities((1..17).toList()).validate(true) }
        for (field in listOf(""""extra":true""", """"lanDirectVersions":null""")) {
            success("""{"relay":true,"computerRoutes":{"versions":[1],$field}}""")
            val error = assertFailsWith<TalosRouteException> { Connections(server.url("/")).negotiatedMode() }
            assertEquals(RouteFailureKind.MALFORMED_DISCOVERY, error.failureKind)
            assertEquals("/v1/capabilities", request().path)
        }
        success("""{"relay":false}""")
        assertEquals(NegotiatedRouteMode.Standalone, Connections(server.url("/")).negotiatedMode())
        assertEquals("/v1/capabilities", request().path)

        success("""{"relay":true}""")
        assertEquals(
            RouteFailureKind.UPGRADE_REQUIRED,
            assertFailsWith<TalosRouteException> { Connections(server.url("/")).negotiatedMode() }.failureKind,
        )
        assertEquals("/v1/capabilities", request().path)

        success("""{"relay":false,"computerRoutes":{"versions":[1]}}""")
        val mode = Connections(server.url("/")).negotiatedMode()
        assertEquals(PublicForwarderKind.CLOUDFLARE, (mode as NegotiatedRouteMode.RouteAware).publicForwarder)
        assertEquals("/v1/capabilities", request().path)
    }

    @Test
    fun nativeProofVerifiesExactRequestBinding() = runBlocking {
        val key = KeyPairGenerator.getInstance("Ed25519").generateKeyPair()
        val encoder = Base64.getUrlEncoder().withoutPadding()
        val publicBytes = key.public.encoded.takeLast(32).toByteArray()
        val id = "ed25519:" + encoder.encodeToString(MessageDigest.getInstance("SHA-256").digest(publicBytes).copyOf(16))
        val device = RouteDevice(key, id, emptyList())
        val fields = device.signNative("computer", id, "v2:binding").split('.')
        assertEquals(5, fields.size)
        assertEquals("v2", fields[0])
        assertContentEquals(publicBytes, Base64.getUrlDecoder().decode(fields[1]))
        val signature = Base64.getUrlDecoder().decode(fields[4])
        val prefix = "talos-native-v2\ncomputer\n$id\n${fields[2]}\n${fields[3]}\n"
        fun verifies(binding: String): Boolean = Signature.getInstance("Ed25519").run {
            initVerify(key.public)
            update((prefix + binding).encodeToByteArray())
            verify(signature)
        }
        assertTrue(verifies("v2:binding"))
        assertFalse(verifies("v2:changed"))
    }

    @Test
    fun configuredRemoteNativeRequiresDeviceProof() = runBlocking {
        val unsignedRemote = Connections(server.url("/"), routesConfig = testRoutesConfig(nativeDeviceSigner = null))
        success("""{"relay":true,"computerRoutes":{"versions":[1]}}""")
        assertEquals(
            RouteFailureKind.UNAUTHENTICATED,
            assertFailsWith<TalosRouteException> {
                unsignedRemote.gateway(credential, "demo-mac").recent()
            }.failureKind,
        )
        assertEquals("/v1/capabilities", request().path)
        assertEquals(1, server.requestCount)

        val signedRemote = Connections(
            server.url("/"),
            routesConfig = testRoutesConfig(nativeDeviceSigner = NativeDeviceSigner { _, _, _ -> "v2.signed-proof" }),
        )
        success("""{"relay":true,"computerRoutes":{"versions":[1]}}""")
        success("""{"sessions":[]}""")
        assertTrue(signedRemote.gateway(credential, "demo-mac").recent().sessions.isEmpty())
        assertEquals("/v1/capabilities", request().path)
        val signed = request()
        assertEquals("/v1/sessions?nodeId=demo-mac&withoutProject=true&limit=20", signed.path)
        assertEquals("ed25519:test-device", signed.getHeader("x-talos-device-key"))
        assertEquals("v2.signed-proof", signed.getHeader("x-talos-device-proof"))
        assertEquals("native", signed.getHeader("x-talos-route-fallback"))
    }
}

package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import kotlin.test.*

class TeamsTest {
    private val server = MockWebServer()
    private val gateway = Connections(server.url("/")).gateway(Credential("user", "Alex", "token"), "mac")
    private val ref = """{"nodeId":"mac","agentId":"ada"}"""
    private val summary = """{"agentRef":$ref,"name":"Ada","teamId":"research","role":"leader",
        "providerKind":"kernel","enabled":true,"available":true,"system":false,"definitionRevision":2,
        "activity":{"lastActivityAt":1700000000},
        "conversationSessionId":"primary","metadata":{"agentRef":$ref,"metadataRevision":4,
        "avatar":{"type":"preset","shape":"orbit","color":"blue","material":"plush"},"modelSelection":{"modelRef":{"id":"m","provider":"x"}}}}"""
    private val profile = """{"summary":$summary,"definition":{"agentId":"ada","providerKind":"kernel",
        "conversationSessionId":"primary","description":"Review"}}"""
    private val work = """{"id":"w","userId":"user","nodeId":"mac","title":"Check","lastActivity":2,
        "boundAgentId":"ada","sessionKind":"work","providerKind":"kernel","hasActiveTurn":true}"""

    @AfterTest fun close() = server.shutdown()

    private fun success(value: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$value}"""))
    }

    @Test fun directoryChecksComputerAndEditPreservesModelAndRevisions() = runBlocking {
        success("""{"data":[$summary]}""")
        val member = gateway.teamMembers("research").single()
        assertEquals(1700000000L, member.activity?.lastActivityAt)
        assertEquals("/v1/agents?limit=100&nodeId=mac&teamId=research", server.takeRequest().path)
        success(profile)
        gateway.saveMember(TeamDraft("ada", "research", "Ada", "Review"), member)
        val edit = server.takeRequest()
        assertEquals("PUT", edit.method)
        val body = decode<JsonObject>(edit.body.readUtf8())
        assertEquals("4", body["expectedMetadataRevision"].toString())
        assertEquals("2", body["expectedDefinitionRevision"].toString())
        assertEquals("m", body.obj("modelSelection").obj("modelRef").required("id"))
        assertFalse("providerKind" in body)
        assertEquals("plush", member.metadata?.material)
        assertEquals("plush", body.obj("avatar").required("material"))
        success(profile)
        gateway.saveMember(TeamDraft("ada", "research", "Ada", shape = "screen", color = "ink", material = "matrix"), member)
        assertEquals(decode<JsonObject>("""{"type":"preset","shape":"screen","color":"ink","material":"matrix"}"""),
            decode<JsonObject>(server.takeRequest().body.readUtf8()).obj("avatar"))
        success(profile)
        gateway.saveMember(TeamDraft("ada", "research", "Ada", shape = "redPanda", color = "ink"), member)
        assertFalse("material" in decode<JsonObject>(server.takeRequest().body.readUtf8()).obj("avatar"))
        success(profile)
        gateway.saveMember(TeamDraft("ada", "research", "Ada", shape = "orbit", color = "ink"), member)
        assertFalse("material" in decode<JsonObject>(server.takeRequest().body.readUtf8()).obj("avatar"))
        success("""{"data":[${summary.replace("mac", "foreign")}]}""")
        assertEquals(TalosException.Reason.FORBIDDEN, assertFailsWith<TalosException> { gateway.teamMembers() }.reason)
    }

    @Test fun delegationCompletionRequiresExplicitIds() = runBlocking {
        success("""{"type":"delegations","items":[],"completedIds":["completed"]}""")
        assertEquals(listOf("completed"), gateway.delegationSnapshot("primary").completedIds)
        success("""{"type":"delegations","items":[]}""")
        assertTrue(gateway.delegationSnapshot("primary", "cancelled").completedIds.isEmpty())
    }

    @Test fun reservedPrimaryAllowsFirstContactButRejectsWorkSession() = runBlocking {
        val member = decode<TeamMember>(summary)
        success(profile)
        server.enqueue(MockResponse().setResponseCode(404).setBody("""{"error":{"code":"sessionNotFound"}}"""))
        success("""{"status":"accepted","sessionId":"primary","turnId":"t"}""")
        assertEquals("primary", gateway.sendAgent(member, "Hello", "request"))
        assertEquals("/v1/agents/ada?nodeId=mac", server.takeRequest().path)
        assertEquals("/v1/sessions/primary", server.takeRequest().path)
        assertEquals("/v1/agents/ada/send", server.takeRequest().path)
        success(profile)
        success(primary)
        success("""{"status":"accepted","sessionId":"primary","turnId":"next","messageId":"msg:2"}""")
        assertEquals(Admission("next", AdmissionStatus.ACCEPTED, "msg:2"),
            gateway.sendAgentAdmission(member, "Hello", "another"))
        success(profile)
        success(primary)
        assertEquals(123L, gateway.primaryLastActivity(member, "primary"))
        success(profile)
        success("""{"session":${work.replace("\"w\"", "\"primary\"")}}""")
        assertEquals(TalosException.Reason.FORBIDDEN, assertFailsWith<TalosException> {
            gateway.verifyPrimary(member, "primary")
        }.reason)
    }

    @Test fun privateWorkUsesOnlyBoundListAndRedactedStatus() = runBlocking {
        val member = decode<TeamMember>(summary)
        success("""{"sessions":[$work]}""")
        success("""{"lastCompletedEventSeq":0,"activeTurn":{"identity":{"sessionId":"w","turnId":"t"},
            "messages":[],"state":"running","lastEventId":"e","lastEventSeq":1}}""")
        val snapshot = gateway.workStatus(member, "w")
        assertTrue(snapshot.messages.isEmpty())
        assertEquals("t", snapshot.activeTurnId)
        assertEquals("/v1/sessions?boundAgentId=ada&kind=work&limit=20&nodeId=mac", server.takeRequest().path)
        assertEquals("/v1/sessions/w/active-turn", server.takeRequest().path)
        success("""{"sessions":[]}""")
        assertEquals(TalosException.Reason.FORBIDDEN, assertFailsWith<TalosException> {
            gateway.workStatus(member, "w")
        }.reason)
        assertEquals(3, server.requestCount)
    }

    private val primary = """{"session":{"id":"primary","userId":"user","nodeId":"mac","title":"Chat",
        "sessionKind":"primary","boundAgentId":"ada","providerKind":"kernel","lastActivity":123,
        "modelSelection":{"modelRef":{"provider":"x","id":"m"}}}}"""
    private val image = """{"fileId":"photo","scope":{"type":"personal"},"originalFilename":"photo.png",
        "mimeType":"image/png","sizeBytes":3}"""

    @Test fun libraryChecksBindingBeforeEachPageAndFiltersProjectFiles() = runBlocking {
        val member = decode<TeamMember>(summary)
        val project = image.replace("personal", "project").replace("photo", "other")
        success(profile)
        success(primary)
        success("""{"data":[$project,$image,$image],"nextCursor":"next"}""")
        val page = gateway.agentFiles(member, "a+")
        assertEquals("photo", page.files.single().id)
        assertEquals("next", page.nextCursor)
        assertEquals("/v1/agents/ada?nodeId=mac", server.takeRequest().path)
        assertEquals("/v1/sessions/primary", server.takeRequest().path)
        assertEquals("/v1/files?cursor=a%2B&limit=100&scope=personal&sessionId=primary", server.takeRequest().path)
        success(profile)
        success(primary.replace("ada", "peer"))
        assertEquals(TalosException.Reason.FORBIDDEN, assertFailsWith<TalosException> {
            gateway.agentFiles(member, "next")
        }.reason)
        assertEquals(5, server.requestCount)
    }

    @Test fun fileTurnChecksModelAndUsesPrimaryWithoutOverridingItsSettings() = runBlocking {
        val member = decode<TeamMember>(summary)
        val files = listOf(Attachment("photo", "photo.png", "image/png", 3))
        fun model(kind: String) {
            success(profile)
            success(primary)
            success(primary)
            success("""{"models":[{"provider":"x","id":"m","input":["$kind"]}],
                "defaultModelSelection":{"modelRef":{"provider":"x","id":"m"}}}""")
        }
        model("text")
        assertTrue(assertFailsWith<TalosException> {
            gateway.sendAgentFiles(member, "", "first", files)
        }.attachmentCheckFailed)
        assertEquals(4, server.requestCount)
        model("image")
        success("""{"file":$image}""")
        success("""{"sessionId":"primary","turnId":"t","status":"accepted"}""")
        val result = gateway.sendAgentFiles(member, "", "second", files)
        assertEquals(AdmissionStatus.ACCEPTED, result.status)
        assertEquals(10, server.requestCount)
        repeat(8) { server.takeRequest() }
        assertEquals("/v1/files/photo", server.takeRequest().path)
        val request = server.takeRequest()
        assertEquals("/v1/turns/start", request.path)
        assertEquals("second", request.getHeader("idempotency-key"))
        val body = decode<JsonObject>(request.body.readUtf8())
        assertEquals("primary", body.required("sessionId"))
        assertNull(body["projectId"])
        assertNull(body["providerKind"])
        assertEquals(JsonNull, body["modelSelection"])
        assertEquals(JsonNull, body["userPermissionMode"])
        assertEquals("photo", body.obj("input").getValue("content").jsonArray.single().jsonObject.required("fileId"))
    }

    @Test fun failedPrimaryHistoryPreservesThePublicReasonWithoutInventingAReply() {
        val reason = "The Agent could not complete this request due to an invalid decision."
        val history = """{"data":[{"identity":{"sessionId":"s","turnId":"t"},"completedEventSeq":2,
            "result":{"status":"failed","result":{"messages":[{"messageId":"u","turnId":"t","role":"user",
            "blocks":[{"blockId":"b","content":{"type":"userContent","data":{"type":"text","text":"你的拿手绝活"}}}]}],
            "failure":{"error":{"code":"invalidRequest","message":"$reason","localization":null},"retryable":false}}}}]}"""
        fun snapshot(raw: String) = assertNotNull(Projection.combine("s", decode(raw), Current(lastCompletedEventSeq = 2))).snapshot()
        val failed = snapshot(history)
        assertTrue(failed.lastTurnFailed)
        assertEquals(listOf("你的拿手绝活", ""), failed.messages.map { it.text })
        val status = assertNotNull(failed.messages.last().activity)
        assertEquals(Outcome.FAILED, status.outcome)
        assertTrue(status.items.isEmpty())
        assertEquals("invalidRequest", status.failureCode)
        assertEquals(reason, status.failureMessage)
        assertEquals(TurnFailureReason.INVALID_DECISION, status.failureReason)
        assertTrue(failed.messages.first().isPlainTextInput)
        val writer = history.replace("invalidRequest", "conflict")
            .replace(""""localization":null""", """"localization":{"type":"codexThreadActiveWriter"}""")
        assertEquals(TurnFailureReason.CODEX_THREAD_ACTIVE_WRITER, snapshot(writer).messages.last().activity?.failureReason)
        assertEquals(TurnFailureReason.INVALID_REQUEST,
            snapshot(writer.replace("conflict", "invalidRequest").replace(reason, "ignored")).messages.last().activity?.failureReason)
        for ((publicReason, expected) in listOf(
            "ACP Agent operation failed" to TurnFailureReason.ACP_OPERATION,
            "The Agent ended without a decision." to TurnFailureReason.MISSING_DECISION,
        )) {
            val replay = snapshot(history.replace(reason, publicReason))
            val activity = assertNotNull(replay.messages.last().activity)
            assertEquals("invalidRequest", activity.failureCode)
            assertEquals(publicReason, activity.failureMessage)
            assertEquals(expected, activity.failureReason)
        }
        val skill = """{"blockId":"other","content":{"type":"userContent","data":{"type":"skillSelection"}}}"""
        val mixed = history.replace("\"blocks\":[", "\"blocks\":[$skill,")
        assertFalse(snapshot(mixed).messages.first().isPlainTextInput)
        for (hidden in listOf(" ", "Authorization: Bearer private")) {
            assertNull(snapshot(history.replace(reason, hidden)).messages.last().activity?.failureMessage)
        }
    }

    @Test fun primaryOutcomesMatchSharedCases() {
        val source = checkNotNull(javaClass.getResource("/primary-outcomes.json"))
        val identity = """{"sessionId":"s","turnId":"t"}"""
        for (case in decode<List<JsonObject>>(source.readText())) {
            val data = case.getValue("notice")
            val notices = if (data == JsonNull) "[]" else """[{"eventId":"e","event":{"type":"systemNotice",
                "data":{"identity":$identity,"notice":{"content":{"type":"primaryOutcome","data":$data}}}}}]"""
            val history = """{"data":[{"identity":$identity,"completedEventSeq":2,"completedAt":123,
                "result":{"status":${case["status"]},"result":{"messages":[]}},"notices":$notices}]}"""
            val state = assertNotNull(Projection.combine("s", decode(history), Current(lastCompletedEventSeq = 2)))
            val expected = when (case.required("expected")) {
                "quiet" -> null
                "completed" -> PrimaryCompletion("t", 123, false)
                "failed" -> PrimaryCompletion("t", 123, true)
                else -> error("Unknown Primary outcome")
            }
            assertEquals(expected, state.snapshot().primaryCompletion, case.required("name"))
            assertEquals(case.string("publicText"), state.snapshot().teamReceipts.singleOrNull()?.text, case.required("name"))
        }
    }

    @Test fun historyTrustsOnlyPrimaryOutcomesMatchingTheirTurn() {
        val notice = """{"eventId":"e","eventSeq":2,"event":{"type":"systemNotice","data":{
            "identity":{"sessionId":"s","turnId":"t"},"occurredAt":1700000000,
            "notice":{"content":{"type":"primaryOutcome","data":{
            "kind":"handoff","agentIds":["peer"],"requestId":"r","fileIds":["f"],"text":"Accepted"}}}}}}"""
        val history = """{"data":[{"identity":{"sessionId":"s","turnId":"t"},"completedEventSeq":2,
            "result":{"status":"completed","result":{"messages":[]}},"notices":[
            {"eventId":"ignore","event":{"type":"agent","data":{}}},$notice]}]}"""
        val page = assertNotNull(Projection.combine("s", decode(history), Current(lastCompletedEventSeq = 2))).snapshot()
        val receipt = TeamReceipt("e", "t", "r", "handoff", listOf("peer"), listOf("f"), "Accepted", 1700000000.0, messageId = "primary-outcome:t:2")
        assertEquals(listOf(receipt), page.teamReceipts)
        val latest = Snapshot(emptyList(), null, false, false, false, setOf("later"), olderCursor = "older")
        val merged = assertNotNull(latest.prependingHistory(page, "older"))
        assertEquals(listOf(receipt), latest.preservingHistory(merged).teamReceipts)
        val error = """{"code":"invalidRequest","message":"ACP Agent operation failed"}"""
        val failed = notice.replace("handoff", "failed").replace("\"text\":\"Accepted\"", "\"error\":$error")
        assertEquals(TurnFailureReason.ACP_OPERATION,
            Identity("s", "t").receipts(listOf(decode(failed))).single().failureReason)
        val raw = decode<JsonObject>(notice)
        val unrelated = WireMessage("t", "other", "agent", mutableListOf())
        assertEquals(receipt, Identity("s", "t").receipts(listOf(raw), listOf(unrelated)).single())
        val unsequenced = listOf(JsonObject(raw - "eventSeq"))
        assertNull(Identity("s", "t").receipts(unsequenced, listOf(unrelated)).single().messageId)
        val published = WireMessage("t", "primary-outcome:t:2", "agent", mutableListOf())
        assertEquals(receipt, Identity("s", "t").receipts(unsequenced, listOf(unrelated, published)).single())
        assertFailsWith<TalosException> { Identity("s", "different").receipts(listOf(raw)) }
        val active = Active(Identity("s", "t"), "running", messages = emptyList(), lastEventId = "1",
            lastEventSeq = 1, notices = listOf(raw))
        val projection = assertNotNull(Projection.combine("s", History(data = emptyList()), Current(null, 0, active)))
        assertEquals(listOf(receipt), projection.snapshot().teamReceipts)
        assertEquals(Projection.Change.RELOAD, projection.apply(decode(notice)))
    }

    @Test fun imageAvatarRequiresPersonalImageBeforeUpdatingMetadata() = runBlocking {
        val file = """{"file":{"fileId":"img","scope":{"type":"personal"},"originalFilename":"portrait.png",
            "sizeBytes":100,"mimeType":"image/png"}}"""
        val draft = TeamDraft("ada", "research", "Ada", imageId = "img")
        val member = decode<TeamMember>(summary)
        success(file.replace("image/png", "application/pdf"))
        assertEquals(TalosException.Reason.INVALID_REQUEST,
            assertFailsWith<TalosException> { gateway.saveMember(draft, member) }.reason)
        assertEquals("GET", server.takeRequest().method)
        success(file)
        success(profile.replace(""""type":"preset","shape":"orbit","color":"blue","material":"plush"""", """"type":"image","fileId":"img""""))
        assertEquals("img", gateway.saveMember(draft, member).metadata?.imageId)
        assertEquals("/v1/files/img", server.takeRequest().path)
        val avatar = decode<JsonObject>(server.takeRequest().body.readUtf8()).obj("avatar")
        assertEquals("image", avatar.required("type"))
        assertEquals("img", avatar.required("fileId"))
        assertNull(avatar["shape"])
    }

    @Test fun memberModelChangeUsesFreshMemberCatalogAndPreservesRevision() = runBlocking {
        val member = decode<TeamMember>(summary)
        val model = ProviderModel("x", "new", "New")
        val draft = TeamDraft("ada", "research", "Ada", selection = ProviderOptions("kernel", model, "high"))
        val catalog = """{"models":[{"provider":"x","id":"new","selection_capabilities":{
            "reasoning":"effort","reasoning_efforts":["high"]}}],"defaultModelSelection":{
            "modelRef":{"provider":"x","id":"new"},"agentOptions":{}}}"""
        success(catalog)
        success(profile)
        gateway.saveMember(draft, member)
        assertEquals("/v1/models?agentId=ada&nodeId=mac", server.takeRequest().path)
        val body = decode<JsonObject>(server.takeRequest().body.readUtf8())
        assertEquals("4", body["expectedMetadataRevision"].toString())
        val selection = body.obj("modelSelection")
        assertEquals("new", selection.obj("modelRef").required("id"))
        assertEquals("high", selection.required("reasoningEffort"))
        assertTrue(selection.obj("agentOptions").isEmpty())
        success(catalog.replace("high", "low"))
        assertEquals(TalosException.Reason.INVALID_REQUEST,
            assertFailsWith<TalosException> { gateway.saveMember(draft, member) }.reason)
        assertEquals(3, server.requestCount)
    }
}

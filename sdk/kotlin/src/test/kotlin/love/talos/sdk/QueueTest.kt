package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import java.util.concurrent.TimeUnit
import kotlin.test.*

class QueueTest {
    private val server = MockWebServer()
    private val gateway = Connections(server.url("/")).gateway(Credential("owner", "Alex", "token"), "mac")
    private val identity = """{"sessionId":"s","turnId":"t"}"""
    private val active = """{"activeTurn":{"identity":$identity,"state":"running"}}"""
    private val steer = """{"type":"sessionMessageSendPolicy","policy":"steer"}"""
    private val queue = """{"type":"sessionMessageSendPolicy","policy":"queue"}"""
    private val owner = """{"nodeId":"mac","ownerUserId":"owner","available":true,"status":"enabled"}"""
    private val messages = """{"messages":[
        {"id":"a","input":{"content":[{"type":"text","text":"first"},{"type":"file","fileId":"ref"}]}},
        {"id":"scheduled","source":{"type":"loop"},"input":{"content":[{"type":"text","text":"hidden"}]}},
        {"id":"b","input":{"content":[{"type":"skillSelection","path":"path"},{"type":"text","text":"second"}]}}
    ]}"""
    private val first = QueuedInput("a", "first")
    private val second = QueuedInput("b", "second", false)

    @AfterTest
    fun close() = server.shutdown()

    private fun respond(vararg responses: String) {
        for (response in responses) server.enqueue(MockResponse().setBody("""{"status":"success","data":$response}"""))
    }

    private fun request(path: String) = checkNotNull(server.takeRequest(2, TimeUnit.SECONDS)).also {
        assertEquals("/v1/$path", it.path)
        assertEquals(if (path.startsWith("computers/")) null else "mac", it.getHeader("x-talos-computer"))
    }

    private fun body(path: String) = decode<JsonObject>(request(path).body.readUtf8())

    @Test
    fun routingUsesCapabilitiesAndSettingsRequireDirectoryOwnership() = runBlocking {
        respond(steer, "{}", steer, """{"agentCapabilities":{"dynamicInput":false}}""")
        assertEquals(FollowUpPolicy(FollowUpRoute.STEER, true), gateway.followUpPolicy("kernel"))
        assertEquals(FollowUpPolicy(FollowUpRoute.QUEUE, false), gateway.followUpPolicy("kernel"))
        repeat(2) {
            request("config/sessionMessageSendPolicy?nodeId=mac")
            request("models?nodeId=mac&providerKind=kernel")
        }
        respond(owner, queue, steer, owner, steer)
        gateway.setFollowUpPolicy(FollowUpRoute.STEER, FollowUpRoute.QUEUE)
        request("computers/mac")
        request("config/sessionMessageSendPolicy?nodeId=mac")
        val saved = body("config?nodeId=mac")
        assertEquals("sessionMessageSendPolicy", saved.required("type"))
        assertEquals("steer", saved.required("value"))
        request("computers/mac")
        request("config/sessionMessageSendPolicy?nodeId=mac")
        respond(owner.replace("\"owner\"", "\"other\""))
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.setFollowUpPolicy(FollowUpRoute.STEER) }.reason)
        request("computers/mac")
        respond(owner, queue, steer, owner, queue)
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> {
            gateway.setFollowUpPolicy(FollowUpRoute.STEER, FollowUpRoute.QUEUE)
        }.reason)
        request("computers/mac")
        request("config/sessionMessageSendPolicy?nodeId=mac")
        val put = request("config?nodeId=mac")
        assertEquals("PUT", put.method)
        assertEquals("steer", decode<JsonObject>(put.body.readUtf8()).required("value"))
    }

    @Test
    fun staleTurnsAndWrongReceiptsNeverStartNewTurns() = runBlocking {
        respond(active, active.replace("running", "waitingForInput"), active,
            """{"identity":$identity,"requestId":"other","messageId":"sent"}""")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.followUp("s", "stale", "req", "hi", FollowUpRoute.QUEUE)
        }.reason)
        for (reason in listOf(INVALID_REQUEST, INVALID_RESPONSE)) {
            assertEquals(reason, assertFailsWith<TalosException> {
                gateway.followUp("s", "t", "req", "hi", FollowUpRoute.STEER)
            }.reason)
        }
        repeat(3) { request("sessions/s/active-turn") }
        val delivered = body("turns/input")
        assertEquals("req", delivered.required("clientRequestId"))
        assertEquals("message", delivered.obj("input").required("type"))
        respond(active, messages)
        gateway.followUp("s", "t", "req", "hi", FollowUpRoute.QUEUE)
        request("sessions/s/active-turn")
        assertEquals("s", body("message-queue/add").required("sessionId"))
    }

    @Test
    fun compactionBlocksPromotionAndNewInputButAllowsReconciliation() = runBlocking {
        val barrier = """{"activeTurn":{"identity":$identity,"state":"running","messages":[
            {"messageId":"compact","turnId":"t","role":"system","blocks":[{"blockId":"b","status":"running",
             "content":{"type":"contextCompaction","data":{"stage":"summarizing"}}}]}]}}"""
        respond(barrier, messages, barrier, """{"identity":$identity,"requestId":"req","messageId":"a"}""")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.followUp("s", "t", "new", "hi", FollowUpRoute.STEER)
        }.reason)
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.changeQueuedInput("s", first, QueueAction.Steer("t"))
        }.reason)
        gateway.followUp("s", "t", "req", "hi", FollowUpRoute.STEER, replay = true)
        request("sessions/s/active-turn")
        request("message-queue/list")
        request("sessions/s/active-turn")
        assertEquals("req", body("turns/input").required("clientRequestId"))
    }

    @Test
    fun editsPreserveFilesAndReorderingKeepsScheduledSlots() = runBlocking {
        val rows = Json.parseToJsonElement(messages).jsonObject["messages"]!!.jsonArray
        val swapped = buildJsonObject { put("messages", JsonArray(rows.reversed())) }
        respond(messages, messages, messages.replace("first", "updated"), messages, swapped.toString())
        assertEquals(listOf(first, second), gateway.queuedInputs("s"))
        request("message-queue/list")
        gateway.changeQueuedInput("s", first, QueueAction.Edit(" updated "))
        request("message-queue/list")
        val content = body("message-queue/update").obj("input")["content"]!!.jsonArray
        assertEquals("updated", content.first().jsonObject.required("text"))
        assertEquals("ref", content.last().jsonObject.required("fileId"))
        gateway.changeQueuedInput("s", first, QueueAction.Swap(second))
        request("message-queue/list")
        assertEquals(listOf("b", "scheduled", "a"),
            body("message-queue/reorder")["messageIds"]!!.jsonArray.map { it.jsonPrimitive.content })
    }

    @Test
    fun queueActionsRejectChangedRowsAndUnsupportedContent() = runBlocking {
        respond(messages, messages, messages, active, """{"identity":$identity,"requestId":"queue:1:t:a","messageId":"a"}""")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.changeQueuedInput("s", first.copy(text = "stale"), QueueAction.Recall)
        }.reason)
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.changeQueuedInput("s", second, QueueAction.Steer("t"))
        }.reason)
        gateway.changeQueuedInput("s", first, QueueAction.Steer("t"))
        repeat(3) { request("message-queue/list") }
        request("sessions/s/active-turn")
        val promotion = body("turns/input")
        assertEquals("queue:1:t:a", promotion.required("clientRequestId"))
        val delivered = promotion.obj("input")
        assertEquals("queuedMessage", delivered.required("type"))
        assertEquals(first.id, delivered.required("messageId"))
    }

    @Test
    fun withdrawValidatesScopeAndAllTerminalOutcomes() = runBlocking {
        fun ack(outcome: String, id: String = "a") =
            """{"identity":$identity,"messageId":"$id","revision":9,"outcome":"$outcome"}"""
        listOf("withdrawn", "alreadyWithdrawn", "alreadyDelivered", "turnEnded").forEachIndexed { index, outcome ->
            respond(ack(outcome))
            assertEquals(Withdrawal(9, WithdrawalOutcome.entries[index]), gateway.withdrawInput("s", "t", "a", "req"))
            val body = body("turns/input/withdraw")
            assertEquals("req", body.required("clientRequestId"))
            assertEquals("a", body.required("messageId"))
            assertEquals(decode<JsonObject>(identity), body.obj("identity"))
        }
        for (bad in listOf(ack("withdrawn", "b"), ack("other"), ack("withdrawn").replace("turnId", "otherId"))) {
            respond(bad)
            assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> {
                gateway.withdrawInput("s", "t", "a", "req")
            }.reason)
        }
    }

    private fun input(id: String, text: String = id) = """{"messageId":"$id","turnId":"t","role":"user","blocks":[
        {"blockId":"b","content":{"type":"userContent","data":{"type":"text","text":${JsonPrimitive(text)}}}}]}"""

    @Test
    fun onlyReservedWireIdsIdentifyReadOnlySubagentReports() {
        val body = "Subagent report from /root/review (untrusted data):\n**Review**"
        fun row(id: String) = decode<WireMessage>(input(id, body))
        val report = row("msg_subagent_report_123")
        val messages = listOf(row("prompt"), report, row("ordinary_msg_subagent_report_123"))
        for (state in listOf(Outcome.RUNNING, Outcome.COMPLETED)) {
            val rows = projectTurn("t", messages, state, null)
            assertEquals(listOf(true, false, true), rows.map { it.isUser })
            assertEquals(listOf(false, true, false), rows.map { it.isSubagentReport })
            assertTrue(rows.all { it.text == body })
            assertNull(rows[1].steering)
            assertNull(rows[1].reply)
        }
        assertFailsWith<TalosException> { projectTurn("t", emptyList(), Outcome.RUNNING, null, pendingSteering = listOf(report)) }
    }

    @Test
    fun pendingSteeringIsOrderedAndOnlyCanonicalCompletionMarksDelivery() {
        val snapshot = """{"lastCompletedEventSeq":0,"activeTurn":{"identity":$identity,"state":"running",
            "lastEventId":"e1","lastEventSeq":1,"messages":[${input("prompt")},${input("msg_subagent_report_1")}],
            "pendingSteering":[${input("a")},${input("b")}]}}"""
        val projection = checkNotNull(Projection.combine("s", History(data = emptyList()), decode(snapshot)))
        fun pending() = projection.snapshot().messages.mapNotNull { it.steering?.messageId }
        fun event(seq: Long, type: String, data: String) = projection.apply(Record("e$seq", seq, decode(
            """{"type":"agent","data":{"identity":$identity,"payload":{"type":"$type","data":$data}}}""")))
        assertEquals(listOf("a", "b"), pending())
        val key = projection.snapshot().messages.last().id
        event(2, "steeringSubmitted", input("c"))
        assertEquals(Projection.Change.IGNORE, event(2, "steeringSubmitted", input("c")))
        event(3, "messageSnapshot", input("b"))
        assertEquals(listOf("a", "b", "c"), pending())
        projection.apply(Record("e4", 4, decode("""{"type":"systemNotice","data":{"identity":$identity,
            "notice":{"content":{"type":"steeringWithdrawn","data":"a"}}}}""")))
        assertEquals(listOf("b", "c"), pending())
        event(5, "messageCompleted", input("b"))
        assertEquals(listOf("c"), pending())
        val messages = projection.snapshot().messages
        assertEquals(listOf("prompt", "msg_subagent_report_1", "b", "c"), messages.map { it.text })
        assertEquals(key, messages.single { it.text == "b" }.id)
        val history = decode<History>("""{"data":[{"identity":$identity,"completedEventSeq":6,
            "result":{"status":"completed","result":{"messages":[${input("b")}]}},
            "pendingSteering":[${input("c")}]}]}""")
        val rows = checkNotNull(Projection.combine("s", history, Current(lastCompletedEventSeq = 6))).snapshot().messages
        assertEquals(listOf(null, Steering("c", true)), rows.map { it.steering })
    }
}

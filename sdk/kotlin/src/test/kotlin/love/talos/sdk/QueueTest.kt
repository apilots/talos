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
    fun editsPreserveFilesAndReorderingKeepsScheduledSlots() = runBlocking {
        respond(messages, messages, messages, messages, messages)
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
        respond(messages, messages, messages, """{"identity":$identity,"messageId":"sent"}""")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.changeQueuedInput("s", first.copy(text = "stale"), QueueAction.Recall)
        }.reason)
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.changeQueuedInput("s", second, QueueAction.Steer("t"))
        }.reason)
        gateway.changeQueuedInput("s", first, QueueAction.Steer("t"))
        repeat(3) { request("message-queue/list") }
        val delivered = body("turns/input").obj("input")
        assertEquals("queuedMessage", delivered.required("type"))
        assertEquals(first.id, delivered.required("messageId"))
    }

    @Test
    fun secondUserMessageWithinOneTurnIsASteer() {
        val messages = listOf("prompt", "follow").map { id ->
            decode<WireMessage>("""{"messageId":"$id","turnId":"t","role":"user","blocks":[
                {"blockId":"b","content":{"type":"userContent","data":{"type":"text","text":"$id"}}}]}""")
        }
        for (outcome in listOf(Outcome.RUNNING, Outcome.COMPLETED)) {
            val rows = projectTurn("t", messages, outcome, null)
            assertEquals(listOf(false, true), rows.filter { it.isUser }.map { it.isSteer })
        }
    }
}

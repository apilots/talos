package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonObject
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import java.util.UUID
import kotlin.test.*

class WorkersTest {
    private val server = MockWebServer()
    private val gateway = Connections(server.url("/")).gateway(Credential("user", "Alex", "token"), "mac")

    @AfterTest fun close() = server.shutdown()

    private fun success(value: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$value}"""))
    }

    @Test fun rosterFollowsOpaqueCursorsAndRejectsParentReferences() = runBlocking {
        val child = """{"subagent":{"sessionId":"sub","path":"/root/sub"},"status":"waitingUserAction","statusAt":7}"""
        success("""{"data":[$child],"nextCursor":"a+"}""")
        success("""{"data":[$child]}""")
        assertTrue(gateway.subagents("source").single().status.active)
        assertEquals("/v1/sessions/source/subagents?limit=32", server.takeRequest().path)
        assertEquals("/v1/sessions/source/subagents?limit=32&cursor=a%2B", server.takeRequest().path)
        success("""{"data":[$child]}""")
        assertEquals(TalosException.Reason.INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.subagents("sub") }.reason)
    }

    @Test fun sideDirectoryAndQuestionsStayBoundToTheirRoot() = runBlocking {
        val child = """{"subagent":{"sessionId":"sub","path":"/root/sub","parent":{"sessionId":"source","turnId":"t"}},
            "status":"completed","statusAt":8,"side":{"title":"Plan","effectiveMode":"askForApproval"},
            "modelSelection":{"modelRef":{"provider":"demo","id":"mini"},"reasoningEffort":"high"}}"""
        success("""{"data":[$child]}""")
        val row = gateway.sideChats("source").single()
        assertEquals("Plan", row.title)
        assertEquals("high", row.effort)
        assertEquals("/v1/sessions/source/subagents?limit=32&sides=true", server.takeRequest().path)
        success("""{"data":[$child]}""")
        assertFailsWith<TalosException> { gateway.sideChats("foreign") }
        server.takeRequest()
        val receipt = """{"sessionId":"sub","turnId":"answer"}"""
        success(receipt)
        assertEquals(SideTurn("sub", "answer"), gateway.askSide("source", null, "request", "Plan?"))
        val call = server.takeRequest()
        assertEquals("/v1/sessions/source/side-chat", call.path)
        val body = decode<JsonObject>(call.body.readUtf8())
        assertEquals("request", body.required("clientRequestId"))
        assertNull(body.string("sideId"))
        assertFalse("providerKind" in body)
        assertEquals("""{"content":[{"type":"text","text":"Plan?"}]}""", body.obj("input").toString())
        success(receipt)
        gateway.askSide("source", "sub", "follow", "Why?", options = ProviderOptions(permission = "askForApproval"))
        val follow = decode<JsonObject>(server.takeRequest().body.readUtf8())
        assertEquals("sub", follow.required("sideId"))
        assertEquals("askForApproval", follow.required("userPermissionMode"))
        success(receipt)
        assertEquals(TalosException.Reason.INVALID_RESPONSE, assertFailsWith<TalosException> {
            gateway.askSide("source", "other", "again", "Why?")
        }.reason)
    }

    @Test fun swarmDecisionsPreservePlanAndRejectForeignReceipts() = runBlocking {
        val task = """{"taskId":"task","status":"pendingConfirmation","objective":"Review","latestSeq":0,
            "revision":{"objectiveRevision":4,"planRevision":7},"plan":{"costWarning":"Cost","successCriteria":["Read"],
            "members":[{"memberId":"m","name":"A","dependsOn":[],"role":"worker","responsibility":"Read"}]},
            "progress":[],"reservations":[{"assignmentId":"private"}]}"""
        success("""{"enabled":true,"tasks":[$task]}""")
        val row = gateway.swarms("source").single()
        assertFalse(row.toString().contains("private"))
        assertEquals("mac", server.takeRequest().getHeader("x-talos-computer"))
        assertFalse(row.plan.copy(successCriteria = listOf("测".repeat(1366))).hasValidText)
        val id = UUID.randomUUID()
        success(task)
        gateway.decideSwarm("source", row, SwarmAction.Edit(row.plan), id)
        val call = decode<JsonObject>(server.takeRequest().body.readUtf8())
        assertEquals("swarm/decide", call.required("method"))
        val decision = call.obj("params").obj("decision")
        assertEquals(id.toString(), decision.required("clientRequestId"))
        assertEquals(row.revision, decision.obj("expectedRevision").read<SessionSwarm.Revision>())
        assertEquals(row.plan, decision.obj("action").obj("edit").read<SessionSwarm.Plan>())
        success(task.replace("\"task\"", "\"other\""))
        assertEquals(TalosException.Reason.INVALID_RESPONSE, assertFailsWith<TalosException> {
            gateway.decideSwarm("source", row, SwarmAction.Confirm, UUID.randomUUID())
        }.reason)
    }

    @Test fun boardUsesExclusiveCursor() = runBlocking {
        success("""{"latestSeq":4,"hasMore":true,"posts":[{"seq":4,"body":"review","sender":"m"}]}""")
        assertEquals(TalosException.Reason.INVALID_RESPONSE, assertFailsWith<TalosException> {
            gateway.swarmBoard("source", "task", 4)
        }.reason)
    }
}

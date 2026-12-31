package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import kotlin.test.*

class SessionManagementTest {
    private val server = MockWebServer()
    private val gateway = Connections(server.url("/")).gateway(Credential("u", "Alex", "token"), "mac")
    private val row = """{"id":"one","userId":"u","nodeId":"mac","projectId":"p","title":"Sample","sessionKind":"standard",
        "providerKind":"kernel","lastActivity":42,"hasActiveTurn":false,"pinned":true,"modelSelection":{},
        "usage":{"context":{"contextWindowTokens":1000,"usedTokens":500},"tokens":{"total_tokens":700}}}"""

    @AfterTest
    fun close() = server.shutdown()

    private fun respond(data: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$data}"""))
    }

    @Test
    fun pinnedPaginationDeduplicatesAndRejectsForeignProjects() = runBlocking {
        respond("""{"sessions":[$row],"nextCursor":"more"}""")
        respond("""{"sessions":[$row,${row.replace("one", "two")}]}""")
        assertEquals(listOf("one", "two"), gateway.pinnedSessions("p").map { it.id })
        assertEquals("/v1/sessions?limit=50&nodeId=mac&pinned=true&projectId=p", server.takeRequest().path)
        assertEquals("/v1/sessions?after=more&limit=50&nodeId=mac&pinned=true&projectId=p", server.takeRequest().path)
        respond("""{"sessions":[$row]}""")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.pinnedSessions("foreign") }.reason)
    }

    @Test
    fun passiveActionsValidateScopeBeforeRename() = runBlocking {
        respond("""{"session":$row}""")
        assertEquals(SessionActionState("Sample", true, true, 1000L, 500L, 700L), gateway.sessionActions("one", "p"))
        assertEquals("/v1/sessions/one?passive=true", server.takeRequest().path)
        respond("""{"session":$row}""")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.renameSession("one", "new") }.reason)
        respond("""{"session":$row}""")
        respond("""{"session":${row.replace("Sample", "new")}}""")
        assertEquals("new", gateway.renameSession("one", " new ", "p"))
        repeat(2) { assertEquals("GET", server.takeRequest().method) }
        val patch = server.takeRequest()
        assertEquals("PATCH", patch.method)
        assertEquals("new", decode<JsonObject>(patch.body.readUtf8()).required("title"))
    }

    @Test
    fun forkPinAndDeleteValidateAcknowledgements() = runBlocking {
        respond(row.replace("one", "child"))
        respond("""{"session":${row.replace("one", "child")}}""")
        respond("""{"activeTurn":null}""")
        val branch = gateway.forkSessionSummary("one", "p", "t", "request")
        assertEquals("child", branch.id)
        assertEquals("p", branch.projectId)
        val fork = server.takeRequest()
        assertEquals("/v1/sessions/one/fork", fork.path)
        val body = decode<JsonObject>(fork.body.readUtf8())
        assertEquals("t", body.required("atTurnId"))
        assertEquals("request", body.required("requestId"))
        assertEquals("/v1/sessions/child", server.takeRequest().path)
        assertEquals("/v1/sessions/child/active-turn", server.takeRequest().path)
        respond("""{"session":$row}""")
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.setPinned("one", false) }.reason)
        assertEquals("PATCH", server.takeRequest().method)
        respond("""{"success":false}""")
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.deleteSession("one") }.reason)
        assertEquals("DELETE", server.takeRequest().method)
    }
}

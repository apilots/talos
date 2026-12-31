package love.talos.sdk

import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import kotlin.test.*

class CommandsTest {
    private val server = MockWebServer()
    private val gateway = Connections(server.url("/")).gateway(Credential("user", "Alex", "token"), "mac")
    private val row = """{"session":{"id":"session","userId":"user","nodeId":"mac","sessionKind":"standard",
        "title":"Chat","pinned":false,"projectId":"project","modelSelection":{"modelRef":{"id":"m"}},"usage":{"tokens":{"total_tokens":95},
        "context":{"usedTokens":7,"contextWindowTokens":100}}}}"""

    @AfterTest fun close() = server.shutdown()

    private fun success(data: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$data}"""))
    }

    @Test fun commandsCheckOwnerBeforeMutatingAndValidateTheReceipt() = runBlocking {
        success(row)
        assertEquals(SessionActionState("Chat", false, true, 100, 7, 95, "m"), gateway.sessionActions("session", "project"))
        assertEquals("/v1/sessions/session?passive=true", server.takeRequest().path)
        success(row)
        assertEquals(TalosException.Reason.FORBIDDEN, assertFailsWith<TalosException> {
            gateway.changeContext("session", null, ContextAction.CLEAR)
        }.reason)
        assertEquals("GET", server.takeRequest().method)
        success(row)
        success(row.replace("mac", "other"))
        assertEquals(TalosException.Reason.FORBIDDEN, assertFailsWith<TalosException> {
            gateway.changeContext("session", "project", ContextAction.COMPACT)
        }.reason)
        assertEquals("GET", server.takeRequest().method)
        assertEquals("/v1/sessions/session/compact", server.takeRequest().path)
    }

    @Test fun localContextReceiptsNeedASecondOwnerReadAndNeverReplayTheWrite() = runBlocking {
        for (action in ContextAction.entries) {
            success(row)
            success(row.replace("mac", "local"))
            success(row)
            gateway.changeContext("session", "project", action)
            assertEquals("GET", server.takeRequest().method)
            assertEquals("POST", server.takeRequest().method)
            val confirmation = server.takeRequest()
            assertEquals("GET", confirmation.method)
            assertEquals("mac", confirmation.getHeader("x-talos-computer"))
        }
        success(row)
        success(row.replace("mac", "local"))
        success(row.replace("mac", "different"))
        assertEquals(TalosException.Reason.FORBIDDEN, assertFailsWith<TalosException> {
            gateway.changeContext("session", "project", ContextAction.CLEAR)
        }.reason)
    }

    @Test fun suggestionsUseTheCurrentComputer() = runBlocking {
        val skill = """{"name":"review","scope":"plugin","enabled":true,"description":"Read",
            "metadata":{"display_name":"Review"}}"""
        success("""{"data":[$skill]}""")
        assertEquals("Review", gateway.suggestSkills("re").single().title)
        val request = server.takeRequest()
        assertEquals("mac", request.getHeader("x-talos-computer"))
        assertEquals("/v1/skills/suggest?limit=8&nodeId=mac&query=re", request.path)
    }
}

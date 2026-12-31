package love.talos.sessions

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.Credential
import love.talos.sdk.TalosClient
import love.talos.sdk.TalosException
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.*
import org.junit.Test
import java.net.InetAddress
import java.util.concurrent.TimeUnit

class SessionActionsTest {
    @Test
    fun forkRetryReusesRequestUntilSuccessfullyOpened() = runBlocking {
        MockWebServer().use { server ->
            server.start(InetAddress.getByName("127.0.0.1"), 0)
            val client = TalosClient.forOrigin("http://127.0.0.1:${server.port}")
            val forks = SessionForks(client.forComputer(Credential("u", "Alex", "test"), "mac"), "source", "p")
            val child = """{"id":"child","userId":"u","nodeId":"mac","projectId":"p","title":"Branch",
                "sessionKind":"standard","providerKind":"kernel","lastActivity":42}"""
            fun respond(data: String) {
                server.enqueue(MockResponse().setBody("""{"status":"success","data":$data}"""))
            }
            fun request(path: String) = requireNotNull(server.takeRequest(2, TimeUnit.SECONDS)).also {
                assertEquals("/v1/sessions/$path", it.path)
            }
            val ids = listOf("foreign", "p", "p").map { project ->
                respond(child)
                respond("""{"session":${child.replace("\"p\"", "\"$project\"")}}""")
                respond("""{"activeTurn":null}""")
                try {
                    val opened = forks.create("turn")
                    assertEquals("p", project)
                    assertEquals("child", opened.id)
                    assertEquals("p", opened.projectId)
                } catch (error: TalosException) {
                    assertEquals("foreign", project)
                    assertEquals(TalosException.Reason.FORBIDDEN, error.reason)
                }
                val body = Json.parseToJsonElement(request("source/fork").body.readUtf8()).jsonObject
                assertEquals("turn", body.getValue("atTurnId").jsonPrimitive.content)
                request("child")
                request("child/active-turn")
                body.getValue("requestId").jsonPrimitive.content
            }
            assertTrue(ids.all { it.isNotBlank() })
            assertEquals(ids[0], ids[1])
            assertNotEquals(ids[1], ids[2])
        }
    }
}

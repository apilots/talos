package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.INVALID_REQUEST
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import java.util.concurrent.TimeUnit
import kotlin.test.*

class GitTest {
    private val server = MockWebServer()
    private val client = Connections(server.url("/")).gateway(Credential("u", "Test", "token"), "mac")
    private val status = """{"unavailable":true,"worktrees":[],"nativeRecovery":{"revision":7,"path":"/old"},
        "removal":{"branch":"topic","checkout":"/old","state":"pendingApproval","operationId":"op",
            "head":"abc","expiresAt":42,"mergedInto":"main","mergeCommit":"def"}}"""

    @AfterTest
    fun close() = server.shutdown()

    private fun success(payload: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$payload}"""))
    }

    private fun body(path: String = "/v1/git/worktree/manage"): JsonObject {
        val request = checkNotNull(server.takeRequest(2, TimeUnit.SECONDS))
        assertEquals(path, request.path)
        assertEquals("mac", request.getHeader("x-talos-computer"))
        return decode(request.body.readUtf8())
    }

    @Test
    fun gitPlacementIsStableAndLimitedToNewProjectSessions() {
        val placement = GitPlacement.Worktree("refs/remotes/origin/dev")
        val restored = decodeGit(encodeGit(placement))
        assertEquals(placement, restored)
        val input = buildJsonObject { addGitPlacement(restored, true, "p") }
        assertEquals(decode<JsonObject>("""{"kind":"createWorktree","baseRef":"refs/remotes/origin/dev"}"""),
            input.obj("gitPlacement"))
        assertEquals("""{"kind":"createWorktree"}""", encodeGit(GitPlacement.Worktree()))
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            buildJsonObject { addGitPlacement(GitPlacement.Checkout("main"), false, "p") }
        }.reason)
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            buildJsonObject { addGitPlacement(GitPlacement.Branch("feature"), true, null) }
        }.reason)
    }

    @Test
    fun checkoutUsesTheProjectSourceAndKeepsFullRefs() = runBlocking {
        success("""{"checkout":{"checkoutRoot":"/repo","currentBranch":"refs/heads/main","branches":[
            {"name":"main","kind":"local","fullRef":"refs/heads/main"},
            {"name":"origin/dev","kind":"remoteTracking","fullRef":"refs/remotes/origin/dev"}]}}""")
        val checkout = assertNotNull(client.projectCheckout("p"))
        assertTrue(checkout.branches.first().local)
        assertFalse(checkout.branches.last().local)
        assertEquals("refs/remotes/origin/dev", checkout.branches.last().fullRef)
        assertEquals(decode<JsonObject>("""{"kind":"project","projectId":"p"}"""),
            body("/v1/git/checkout/read").obj("source"))
    }

    @Test
    fun explicitRecoveryPreservesTheExpectedRevisionAndNullTarget() = runBlocking {
        success(status)
        val state = client.worktree("s")
        assertEquals("/old", state.unavailablePath)
        assertEquals("status", body().required("action"))
        success("""{"unavailable":false,"worktrees":[]}""")
        assertFalse(client.repairWorktree("s", null, state.nativeRecovery).unavailable)
        val input = body()
        assertEquals("recoverWithFreshContext", input.required("action"))
        assertEquals(JsonNull, input["checkout"])
        assertEquals(decode<JsonObject>("""{"revision":7,"path":"/old"}"""), input["expected"])
    }

    @Test
    fun removalDecisionRequiresTheSamePendingOperation() = runBlocking {
        success(status)
        val item = assertNotNull(client.worktree("s").removal)
        success(status.replace("abc", "changed"))
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { client.respondRemoval("s", item, true) }.reason)
        assertEquals(2, server.requestCount)
        success(status)
        success(status.replace("pendingApproval", "cancelled"))
        client.respondRemoval("s", item, false)
        repeat(3) { assertEquals("status", body().required("action")) }
        val response = body()
        assertEquals("op", response.required("operationId"))
        assertEquals("cancelled", response.obj("response").obj("response").required("type"))
    }

    @Test
    fun candidatesExcludeOtherSessionsAndAllowRecoveryAtTheOriginalPath() {
        val state = decode<GitWorktree>(status).copy(checkout = "/old")
        val entries = listOf(GitWorktree.Entry("/old", "s"), GitWorktree.Entry("/new"), GitWorktree.Entry("/other", "x"))
        val list = state.copy(worktrees = entries)
        assertEquals(listOf("/old", "/new"), state.candidates("s", list))
        assertEquals(listOf("/new"), state.copy(nativeRecovery = null).candidates("s", list))
    }
}

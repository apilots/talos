package love.talos.sdk

import kotlinx.coroutines.runBlocking
import love.talos.sdk.TalosException.Reason.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import kotlin.test.*

class PreferencesTest {
    private val server = MockWebServer()
    private val gateway = Connections(server.url("/")).gateway(Credential("owner", "Alex", "token"), "mac")
    private val profile = """{"usageAvailable":true,"asOfDate":"2024-03-01","dailyUsage":[
        {"date":"2024-02-28","usageAvailable":true,"usage":{"total_tokens":4294967295}},
        {"date":"2024-02-29","usageAvailable":true,"usage":{"total_tokens":0}},
        {"date":"2024-03-01","usageAvailable":false,"usage":{"total_tokens":10}}],
        "modelUsage":[{"modelRef":{"provider":"A","id":"m"},"usageAvailable":true,"usage":{"total_tokens":9}}],
        "usage":{"total_tokens":9,"cache_read_input_tokens":4}}"""

    private fun respond(json: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$json}"""))
    }

    @AfterTest
    fun close() = server.shutdown()

    @Test
    fun hostCalendarDistinguishesMissingDaysAndZeroIncludingLeapDay() = runBlocking {
        respond(profile)
        val usage = gateway.profileUsage()
        val request = server.takeRequest()
        assertEquals("/v1/profile?nodeId=mac", request.path)
        assertEquals("mac", request.getHeader("x-talos-computer"))
        assertEquals(4L, usage.cacheReads)
        assertEquals(listOf(1f), usage.shares())
        assertEquals(7, usage.buckets(false).size)
        assertEquals(4, usage.buckets(true).size)
        assertEquals(0L, usage.buckets(false)[5].tokens)
        assertNull(usage.buckets(false).last().tokens)
        assertTrue(usage.total(true).partial)
        assertEquals(4294967295L, usage.total(false).tokens)
        respond(profile.replaceFirst("true", "false"))
        val unavailable = gateway.profileUsage()
        assertNull(unavailable.cacheReads)
        assertEquals(usage.days, unavailable.days)
        respond(profile.replace("2024-03-01", "2024-02-30"))
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.profileUsage() }.reason)
    }

    @Test
    fun deviceSwitchRequiresAccountDirectoryAndScopesInstructionsToSelectedComputer() = runBlocking {
        val directory = """{"data":[{"nodeId":"second","ownerUserId":"owner","displayName":"Second","available":true}]}"""
        val target = Computer("second", "Second", true)
        respond(directory.replace("true", "false"))
        assertEquals(UNAVAILABLE, assertFailsWith<TalosException> { gateway.preferencesFor(target) }.reason)
        respond(directory)
        val selected = gateway.preferencesFor(target)
        repeat(2) { assertNull(server.takeRequest().getHeader("x-talos-computer")) }
        respond("""{"doc":{"kind":"identity","path":"IDENTITY.md","exists":false,"content":"stale"}}""")
        assertNull(selected.workspaceIdentity().content)
        val read = server.takeRequest()
        assertEquals("/v1/workspace/docs/identity?nodeId=second", read.path)
        assertEquals("second", read.getHeader("x-talos-computer"))
    }
}

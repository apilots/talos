package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonObject
import love.talos.sdk.TalosException.Reason.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import java.util.concurrent.TimeUnit
import kotlin.test.*

class WorkspaceTest {
    private val server = MockWebServer()
    private val api = Connections(server.url("/"))
    private val gateway = api.gateway(Credential("u", "Alex", "token"), "mac")

    @AfterTest
    fun close() = server.shutdown()

    private fun success(value: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$value}"""))
    }

    private fun request(path: String) = checkNotNull(server.takeRequest(2, TimeUnit.SECONDS)).also {
        assertEquals("mac", it.getHeader("x-talos-computer"))
        assertEquals("/v1/$path", it.requestUrl?.encodedPath)
    }

    @Test
    fun unfinishedTasksRejectEndedDefinitionsAndMismatchedSourceOwners() = runBlocking {
        val page = """{"data":[{"type":"goal","goal":{"id":"g","status":"complete","objective":"Check","sessionId":"s"}}]}"""
        success(page)
        assertEquals("complete", gateway.workspaceTasks(true).items.single().status)
        val body = decode<JsonObject>(request("automation/list").body.readUtf8())
        assertEquals("ended", body.required("scope"))
        success(page)
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.workspaceTasks(false) }.reason)
        success("""{"session":{"id":"s","userId":"other","nodeId":"mac"}}""")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.workspaceSession("s") }.reason)
        assertEquals(3, server.requestCount)
    }

    @Test
    fun builtInJobControlIsBoundToTheExactExecutionInstance() = runBlocking {
        val job = """{"id":"profileUsageRetention","executionInstanceId":"db","computerId":"mac","name":"Retention",
            "timezone":"UTC","schedule":"daily","paused":false,"running":true,"availableActions":["pause","resume","runOnce"]}"""
        success("""{"data":[$job]}""")
        val item = gateway.workspaceJobs().single()
        assertEquals(listOf("pause"), item.actions)
        val other = api.gateway(Credential("other", "Other", "token"), "mac")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { other.controlJob(item, "pause") }.reason)
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { gateway.controlJob(item, "runOnce") }.reason)
        assertEquals(1, server.requestCount)
        success("""{"data":[$job]}""")
        success(job.replace("\"paused\":false", "\"paused\":true"))
        assertTrue(gateway.controlJob(item, "pause").paused)
        repeat(2) { request("builtin-job/list") }
        val control = decode<JsonObject>(request("builtin-job/control").body.readUtf8())
        assertEquals("db", control.required("executionInstanceId"))
        assertEquals("pause", control.required("action"))
        success("""{"data":[$job]}""".replace("\"db\"", "\"another\""))
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { gateway.controlJob(item, "pause") }.reason)
        assertEquals(4, server.requestCount)
    }

    @Test
    fun dreamJobRequiresAnUnchangedLastRunAndConfirmsResume() = runBlocking {
        val job = """{"id":"dreamMemoryMaintenance","executionInstanceId":"db","computerId":"mac","name":"Dream",
            "timezone":"UTC","schedule":"daily","paused":true,"running":false,"lastFinishedAt":123,
            "lastOutcome":{"type":"failed"},"availableActions":["resume","pause","runOnce","runOnce"]}"""
        val page = """{"data":[$job]}"""
        success(page)
        val item = gateway.workspaceJobs().single()
        assertEquals(false, item.succeeded)
        assertEquals(listOf("resume", "runOnce"), item.actions)
        success(page.replace("123", "456"))
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { gateway.controlJob(item, "runOnce") }.reason)
        assertEquals(2, server.requestCount)
        success(page)
        success(job)
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.controlJob(item, "resume") }.reason)
    }

    @Test
    fun installedPluginsRequireTheSameInstallationAndHideManifestDocuments() = runBlocking {
        val plugin = """{"id":"p","kind":"package","metadata":{"name":"Search","description":"Find files"},
            "definition":{"kind":"package"},"status":{"status":"installed","enabled":true,"install_id":"current"}}"""
        val detail = """{"plugin":$plugin,"documents":[{"role":"manifest","media_type":"markdown","contents":"internal"},
            {"role":"readme","media_type":"markdown","contents":"Instructions"}]}"""
        success("""{"plugins":[$plugin]}""")
        val item = gateway.workspacePlugins(false).single()
        success(detail)
        assertEquals("Instructions", gateway.workspacePlugin(item).detail)
        success(detail.replace("current", "different"))
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.togglePlugin(item) }.reason)
        assertEquals(3, server.requestCount)
        success(detail)
        val disabled = detail.replace("true", "false")
        success(disabled)
        success(disabled)
        assertEquals(false, gateway.togglePlugin(item).enabled)
        assertEquals(6, server.requestCount)
    }

    @Test
    fun mcpNeverExposesServerLaunchArgumentsAndRequiresVerifiedReadback() = runBlocking {
        val plugin = """{"id":"p","kind":"mcp_server","metadata":{"name":"Search","description":"Find files"},
            "definition":{"kind":"mcp_server","plugin":{"server":{"transport":{"type":"stdio","env":{"KEY":"hidden"}}}}},
            "status":{"status":"installed","enabled":true,"install_id":"installed"}}"""
        val detail = """{"plugin":$plugin,"documents":[]}"""
        success("""{"plugins":[$plugin]}""")
        val item = gateway.workspacePlugins(false).single()
        assertEquals("MCP · stdio", item.detail)
        assertFalse("hidden" in item.toString())
        assertTrue(item.canToggle)
        success(detail)
        success(detail.replace("true", "false"))
        success(detail)
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.togglePlugin(item) }.reason)
        request("plugin/list")
        request("plugin/read")
        val update = decode<JsonObject>(request("plugin/disable").body.readUtf8())
        assertEquals("installed", update.required("install_id"))
        request("plugin/read")
        Unit
    }

    @Test
    fun composerPickerIncludesOnlyEnabledPluginSkillsAndUsesTheirInvocationNames() = runBlocking {
        val skill = """{"name":"lint","scope":"plugin","metadata":{"display_name":"Review"},
            "enabled":true,"path":"/review/SKILL.md","description":"Check code"}"""
        val disabled = skill.replace("true", "false").replace("lint", "disabled")
        val system = skill.replace("plugin", "system").replace("lint", "system")
        success("""{"data":[$skill,$disabled,$system]}""")
        assertEquals(listOf(PluginSkill("lint", "Review", "Check code")), gateway.pluginSkills())
        val url = checkNotNull(request("skills").requestUrl)
        assertEquals("false", url.queryParameter("include_disabled"))
    }

    @Test
    fun skillPathSelectsAReadOnlyDocument() = runBlocking {
        val skill = """{"path":"/lint/SKILL.md","description":"Checks","name":"Lint"}"""
        success("""{"data":[$skill]}""")
        val item = gateway.workspacePlugins(true).single()
        success("""{"document":{"summary":$skill,"contents":"Run the formatter."}}""")
        assertEquals("Run the formatter.", gateway.workspacePlugin(item).detail)
        request("skills")
        val body = decode<JsonObject>(request("skills/read").body.readUtf8())
        assertEquals("/lint/SKILL.md", body.obj("selector").required("path"))
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { gateway.togglePlugin(item) }.reason)
    }

    @Test
    fun memoryFilterAndDetailRemainBoundToTheSelectedAccountAndComputer() = runBlocking {
        val fields = """"memoryId":"one","title":"Focus","kind":"task","importance":"high",
            "occurredAt":123,"source":{"date":"2026-07-16"}"""
        val page = """{"data":[{$fields,"preview":"Summary"}],"nextCursor":"next"}"""
        val filter = MemoryFilter(" focus ", MemoryKind.TASK, 100, 200)
        success(page)
        val item = gateway.memories(filter).items.single()
        val url = checkNotNull(request("memory/entries").requestUrl)
        assertEquals("focus", url.queryParameter("query"))
        assertEquals("task", url.queryParameter("kinds"))
        assertEquals("100", url.queryParameter("sinceAt"))
        assertEquals("200", url.queryParameter("untilAt"))
        val other = api.gateway(Credential("other", "Other", "token"), "mac")
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> { other.memory(item) }.reason)
        success("""{"memory":{$fields,"body":"Full text"}}""")
        assertEquals("Full text", gateway.memory(item).text)
        success("""{"file":{"date":"2026-07-17","content":"Another day"}}""")
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.memoryDay(item) }.reason)
        success(page)
        assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.memories(filter, "next") }.reason)
    }
}

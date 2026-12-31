package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import java.util.concurrent.TimeUnit
import kotlin.test.*

class ModesTest {
    private val server = MockWebServer()
    private val gateway = Connections(server.url("/")).gateway(Credential("actor", "Alex", "token"), "demo-mac")
    private val session = "demo-session"
    private val goal = """{"sessionId":"$session","goal":{"id":"demo-goal","sessionId":"$session",
        "objective":"Ship","status":"active"},"loops":[]}"""
    private val loop = """{"id":"demo-loop","sessionId":"$session","prompt":"Check CI","status":"active",
        "schedule":{"type":"fixedInterval","minutes":5},"nextDueAt":1234,"createdAt":9}"""
    private val loops = """{"sessionId":"$session","loops":[$loop]}"""
    private val skills = """{"data":[
        {"name":"loop","scope":"project","path":"/fake","enabled":true,"read_only":true},
        {"name":"loop","scope":"system","path":"/writable","enabled":true,"read_only":false},
        {"name":"loop","scope":"system","path":"/system/loop/SKILL.md","enabled":true,"read_only":true}
    ]}"""

    @AfterTest
    fun close() = server.shutdown()

    private fun success(data: String) {
        server.enqueue(MockResponse().setBody("""{"status":"success","data":$data}"""))
    }

    private fun request(path: String, fixture: String? = null) {
        val request = checkNotNull(server.takeRequest(2, TimeUnit.SECONDS))
        assertEquals("/v1/$path", request.path)
        assertEquals("Bearer token", request.getHeader("Authorization"))
        assertEquals("demo-mac", request.getHeader("x-talos-computer"))
        if (fixture != null) {
            val cases = checkNotNull(javaClass.getResource("/cases.json")).readText()
            val row = Json.parseToJsonElement(cases).jsonArray.single { it.jsonObject.string("case") == fixture }
            assertEquals(row.jsonObject["value"], Json.parseToJsonElement(request.body.readUtf8()))
        }
    }

    @Test
    fun menuAndSlashReuseTheSameSystemSkillAcrossRetries() = runBlocking {
        val text = "/loop 5m Check CI"
        success("""{"command":{"type":"activate","mode":"loop","prompt":"5m Check CI"}}""")
        success(skills)
        val slash = assertIs<ModeSubmission.Message>(gateway.resolveMode(text, null))
        request("automation/resolve-command")
        request("skills?nodeId=demo-mac&include_disabled=false")
        success(skills)
        assertEquals(slash, gateway.resolveMode("5m Check CI", Mode.LOOP))
        request("skills?nodeId=demo-mac&include_disabled=false")
        val activation = decodeMode(encodeMode(assertNotNull(slash.activation)))
        assertEquals(activation, slash.activation)
        val wrong = Connections(server.url("/")).gateway(Credential("actor", "Alex", "token"), "another")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            wrong.send(session, "demo-request", text, false, activation = activation)
        }.reason)
        success("""{"sessionId":"$session","turnId":"turn","status":"accepted"}""")
        gateway.send(session, "demo-request", text, false, activation = activation)
        request("turns/start", "explicit-loop-turn")
    }

    @Test
    fun neverTreatsManagementCommandsAsPromptsOrUsesUntrustedSkills() = runBlocking {
        assertEquals(ModeSubmission.Message(null), gateway.resolveMode("Explain /goal", null))
        success("""{"command":null}""")
        assertEquals(ModeSubmission.Message(null), gateway.resolveMode("/other", null))
        success("""{"command":{"type":"clearGoal"}}""")
        assertEquals(ModeSubmission.ClearGoal, gateway.resolveMode("/goal clear", null))
        success("""{"command":{"type":"read","mode":"goal"}}""")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { gateway.resolveMode("/goal", null) }.reason)
        success("""{"command":{"type":"activate","mode":"loop","prompt":"Check"}}""")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { gateway.resolveMode("/loop Check", Mode.GOAL) }.reason)
        success(skills.replace("true", "false"))
        assertEquals(UNAVAILABLE, assertFailsWith<TalosException> { gateway.resolveMode("Check", Mode.LOOP) }.reason)
    }

    @Test
    fun pauseChecksTheDisplayedTaskAndRejectsStaleControls() = runBlocking {
        success(goal)
        val state = gateway.modes(session)
        assertFalse(state.canStart(Mode.GOAL))
        assertFalse(state.canStart(Mode.LOOP))
        val task = state.tasks.single()
        success(goal)
        val paused = goal.replace("active", "paused")
        success("""{"effect":"applied","snapshot":$paused}""")
        val result = gateway.controlMode(task, ModeAction.PAUSE)
        assertEquals(ModeAction.RESUME, result.tasks.single().toggle)
        request("automation/read")
        request("automation/read")
        request("automation/execute", "pause-specific-goal")
        success(paused)
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> { gateway.controlMode(task, ModeAction.CLEAR) }.reason)
        assertEquals(4, server.requestCount)
    }

    @Test
    fun cancelsOnlyTheResolvedLoopAndPreservesPendingSettlement() = runBlocking {
        success("""{"command":{"type":"stopLoop","loopId":"demo-loop"}}""")
        val command = gateway.resolveMode("/loop stop demo-loop", null)
        success(loops)
        success(loops)
        success("""{"effect":"pendingSettlement","snapshot":$loops}""")
        val result = gateway.cancelMode(session, command)
        assertTrue(result.pendingSettlement)
        assertEquals(5L, result.tasks.single().intervalMinutes)
        assertEquals(1234L, result.tasks.single().nextDueAt)
        request("automation/resolve-command")
        request("automation/read")
        request("automation/read")
        request("automation/execute", "stop-specific-loop")
    }

    @Test
    fun validatesSessionAndSchedulesBeforeShowingOnlyUnfinishedTasks() = runBlocking {
        for (invalid in listOf(loops.replace(loop, loop.replace(session, "other")), loops.replace(loop, "$loop,$loop"),
            loops.replace("5}", "0}"), goal.replace(session, "other"))) {
            success(invalid)
            assertEquals(INVALID_RESPONSE, assertFailsWith<TalosException> { gateway.modes(session) }.reason)
        }
        val first = loop.replace("demo-loop", "earlier").replace("9}", "1}")
        val stopped = loop.replace("demo-loop", "stopped-id").replace("active", "stopped")
        success(loops.replace(loop, "$loop,$first,$stopped"))
        val state = gateway.modes(session)
        assertEquals(listOf("earlier", "demo-loop"), state.tasks.map { it.id })
        assertTrue(state.canStart(Mode.LOOP))
        assertFalse(state.canStart(Mode.GOAL))
        success(goal.replace("active", "complete"))
        assertTrue(gateway.modes(session).canStart(Mode.GOAL))
    }
}

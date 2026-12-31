package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

data class PluginSkill(val name: String, val label: String, val summary: String)

interface WorkspaceGateway {
    suspend fun pluginSkills(): List<PluginSkill> = fail(UNAVAILABLE)
    suspend fun workspaceTasks(ended: Boolean, cursor: String? = null): WorkspacePage<WorkspaceTask> = fail(UNAVAILABLE)
    suspend fun workspaceSession(id: String): SessionSummary = fail(UNAVAILABLE)
    suspend fun workspaceJobs(): List<WorkspaceJob> = fail(UNAVAILABLE)
    suspend fun controlJob(job: WorkspaceJob, action: String): WorkspaceJob = fail(UNAVAILABLE)
    suspend fun workspacePlugins(skills: Boolean): List<WorkspacePlugin> = fail(UNAVAILABLE)
    suspend fun workspacePlugin(item: WorkspacePlugin): WorkspacePlugin = fail(UNAVAILABLE)
    suspend fun togglePlugin(item: WorkspacePlugin): WorkspacePlugin = fail(UNAVAILABLE)
    suspend fun memories(filter: MemoryFilter, cursor: String? = null): WorkspacePage<WorkspaceMemory> = fail(UNAVAILABLE)
    suspend fun memory(item: WorkspaceMemory): WorkspaceMemory = fail(UNAVAILABLE)
    suspend fun memoryDay(item: WorkspaceMemory): String = fail(UNAVAILABLE)
}

data class WorkspacePage<T>(val items: List<T>, val nextCursor: String? = null)
data class WorkspaceTask(val task: ModeTask, val status: String)
@ConsistentCopyVisibility
data class WorkspaceJob internal constructor(
    internal val userId: String,
    val computerId: String, val executionInstanceId: String, val id: String, val name: String,
    val schedule: String, val timezone: String, val paused: Boolean, val running: Boolean,
    val nextDueAt: Long?, val lastFinishedAt: Long?, val succeeded: Boolean?, val actions: List<String>,
)

internal class ComputerWorkspace(private val http: Transport) : WorkspaceGateway {
    private val node get() = http.nodeId ?: fail(INVALID_REQUEST)
    private val catalog = WorkspaceCatalog(http)

    override suspend fun pluginSkills() = catalog.pluginSkills()
    override suspend fun workspacePlugins(skills: Boolean) = catalog.plugins(skills)
    override suspend fun workspacePlugin(item: WorkspacePlugin) = catalog.plugin(item)
    override suspend fun togglePlugin(item: WorkspacePlugin) = catalog.toggle(item)
    override suspend fun memories(filter: MemoryFilter, cursor: String?) = catalog.memories(filter, cursor)
    override suspend fun memory(item: WorkspaceMemory) = catalog.memory(item)
    override suspend fun memoryDay(item: WorkspaceMemory) = catalog.day(item)

    override suspend fun workspaceTasks(ended: Boolean, cursor: String?): WorkspacePage<WorkspaceTask> {
        val page = http.post("v1/automation/list", buildJsonObject {
            put("scope", if (ended) "ended" else "unfinished")
            put("sessionId", JsonNull)
            put("cursor", cursor)
            put("limit", 50)
        }).read<TaskPage>()
        val seen = mutableSetOf<Triple<String, Mode, String>>()
        val rows = page.data.map { row ->
            val goal = row.goal
            val loop = row.loopTask
            val item = when {
                row.type == "goal" && goal != null && loop == null -> {
                    val state = ModeState(goal.sessionId, goal, emptyList()).snapshot(goal.sessionId)
                    if (ended != state.tasks.isEmpty()) fail()
                    WorkspaceTask(state.tasks.singleOrNull() ?: ModeTask(goal.sessionId, goal.id, Mode.GOAL, goal.objective), goal.status)
                }
                row.type == "loop" && loop != null && goal == null -> {
                    val state = ModeState(loop.sessionId, null, listOf(loop)).snapshot(loop.sessionId)
                    if (ended != state.tasks.isEmpty()) fail()
                    WorkspaceTask(state.tasks.singleOrNull() ?: ModeTask(loop.sessionId, loop.id, Mode.LOOP, loop.prompt,
                        intervalMinutes = loop.schedule.minutes), loop.status)
                }
                else -> fail()
            }
            val task = item.task
            if (!task.sessionId.validComponent() || !seen.add(Triple(task.sessionId, task.mode, task.id))) fail()
            item
        }
        if (page.nextCursor != null && (page.nextCursor.isBlank() || cursor == page.nextCursor)) fail()
        return WorkspacePage(rows, page.nextCursor)
    }

    override suspend fun workspaceSession(id: String): SessionSummary {
        if (!id.validComponent()) fail(INVALID_REQUEST)
        val path = "v1/sessions/${http.segment(id)}"
        val row = http.get(path).obj("session")
        if (row.required("id") != id) fail()
        if (row.required("userId") != http.userId || row.required("nodeId") != node ||
            (row["boundAgentId"] ?: JsonNull) != JsonNull || row.required("sessionKind") != "standard") fail(FORBIDDEN)
        val active = http.get("$path/active-turn")
        val running = active["activeTurn"] != JsonNull
        if (running && active.obj("activeTurn").obj("identity").required("sessionId") != id) fail()
        return SessionSummary(id, row.string("title") ?: fail(), row["lastActivity"]?.readLong() ?: fail(),
            running, row.required("providerKind"), row.string("projectId"))
    }

    override suspend fun workspaceJobs(): List<WorkspaceJob> {
        val response = http.post("v1/builtin-job/list", buildJsonObject { put("computerId", node) })
        val jobs = response.read<JobList>().data.map { it.domain(node, http.userId) }
        if (jobs.distinctBy { it.executionInstanceId to it.id }.size != jobs.size) fail()
        return jobs
    }

    override suspend fun controlJob(job: WorkspaceJob, action: String): WorkspaceJob {
        if (job.userId != http.userId || job.computerId != node || action !in job.actions) fail(FORBIDDEN)
        val current = workspaceJobs().singleOrNull {
            it.id == job.id && it.executionInstanceId == job.executionInstanceId
        } ?: fail(INVALID_REQUEST)
        if (action !in current.actions || current.paused != job.paused || current.running != job.running ||
            current.lastFinishedAt != job.lastFinishedAt || current.name != job.name) fail(INVALID_REQUEST)
        val result = http.post("v1/builtin-job/control", buildJsonObject {
            put("computerId", node)
            put("executionInstanceId", job.executionInstanceId)
            put("jobId", job.id)
            put("action", action)
        }).read<JobRow>().domain(node, http.userId)
        if (result.id != job.id || result.executionInstanceId != job.executionInstanceId) fail()
        if ((action == "pause" && !result.paused) || (action == "resume" && result.paused)) fail()
        return result
    }
}

private fun JsonElement.readLong() = (this as? JsonPrimitive)?.longOrNull ?: fail()

@Serializable
private class TaskPage(val data: List<Row>, val nextCursor: String? = null) {
    @Serializable
    class Row(val type: String, val goal: ModeState.Goal? = null, val loopTask: ModeState.Loop? = null)
}

@Serializable
private class JobList(val data: List<JobRow>)

@Serializable
private class JobRow(
    val computerId: String, val executionInstanceId: String, val id: String, val name: String,
    val schedule: String, val timezone: String, val paused: Boolean, val running: Boolean,
    val nextDueAt: Long? = null, val lastFinishedAt: Long? = null, val lastOutcome: JsonObject? = null,
    val availableActions: List<String>,
) {
    fun domain(node: String, user: String): WorkspaceJob {
        if (computerId != node || executionInstanceId.isBlank()) fail(FORBIDDEN)
        if (id !in setOf("profileUsageRetention", "dreamMemoryMaintenance")) fail()
        val success = when (lastOutcome?.required("type")) {
            null -> null
            "succeeded" -> true
            "failed" -> false
            else -> fail()
        }
        val actions = availableActions.distinct().filter {
            when (it) {
                "pause" -> !paused
                "resume" -> paused
                "runOnce" -> !running
                else -> false
            }
        }
        return WorkspaceJob(user, node, executionInstanceId, id, name, schedule, timezone, paused, running,
            nextDueAt, lastFinishedAt, success, actions)
    }
}

package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

internal class ComputerModes(private val http: Transport) : ModeGateway {
    override suspend fun modes(sessionId: String): ModeSnapshot {
        if (sessionId.isBlank()) fail(INVALID_REQUEST)
        val response = http.post("v1/automation/read", buildJsonObject { put("sessionId", sessionId) })
        return response.read<ModeState>().snapshot(sessionId)
    }

    override suspend fun controlMode(task: ModeTask, action: ModeAction): ModeSnapshot {
        if (task.id.isBlank() || (action != task.toggle && action != task.cancellation)) fail(INVALID_REQUEST)
        // Commands address an ID only. Revalidate the entire displayed task immediately before dispatch.
        if (task !in modes(task.sessionId).tasks) fail(INVALID_REQUEST)
        val target = task.mode.name.lowercase()
        val result = http.post("v1/automation/execute", buildJsonObject {
            put("sessionId", task.sessionId)
            putJsonObject("action") {
                put("target", target)
                putJsonObject("action") {
                    put("type", action.name.lowercase())
                    put(target + "Id", task.id)
                }
            }
        })
        val pending = when (result.required("effect")) {
            "pendingSettlement" -> true
            "applied" -> false
            else -> fail()
        }
        return result.obj("snapshot").read<ModeState>().snapshot(task.sessionId, pending)
    }

    override suspend fun resolveMode(text: String, mode: Mode?): ModeSubmission {
        var selected = mode
        var prompt = text
        if (text.trimStart().startsWith('/')) {
            val response = http.post("v1/automation/resolve-command", buildJsonObject { put("text", text) })
            if (response["command"] != JsonNull) {
                val command = response.obj("command")
                when (command.required("type")) {
                    "activate" -> {
                        selected = Mode.entries.singleOrNull { it.name.lowercase() == command.required("mode") } ?: fail()
                        if (mode != null && selected != mode) fail(INVALID_REQUEST)
                        prompt = command.required("prompt")
                    }
                    "clearGoal", "stopLoop" -> {
                        if (mode != null) fail(INVALID_REQUEST)
                        return if (command.string("type") == "clearGoal") ModeSubmission.ClearGoal
                        else ModeSubmission.StopLoop(command.required("loopId"))
                    }
                    // Management commands must never be sent as ordinary messages.
                    else -> fail(INVALID_REQUEST)
                }
            }
        }
        val resolved = selected ?: return ModeSubmission.Message(null)
        if (prompt.isBlank()) fail(INVALID_REQUEST)
        val nodeId = http.nodeId ?: fail(INVALID_REQUEST)
        val catalog = http.get("v1/skills", mapOf("nodeId" to nodeId, "include_disabled" to "false")).read<ModeSkills>()
        val skill = catalog.data.firstOrNull {
            it.name == resolved.name.lowercase() && it.scope == "system" && it.enabled && it.read_only
        } ?: fail(UNAVAILABLE)
        if (skill.path.isBlank()) fail()
        return ModeSubmission.Message(ModeActivation(nodeId, resolved, skill.path, prompt))
    }
}

@Serializable
private class ModeSkills(val data: List<Entry>) {
    @Serializable
    class Entry(val name: String, val scope: String, val enabled: Boolean, val read_only: Boolean, val path: String)
}

@Serializable
internal class ModeState(val sessionId: String, val goal: Goal? = null, val loops: List<Loop>) {
    @Serializable
    class Goal(val sessionId: String, val id: String, val objective: String, val status: String)

    @Serializable
    class Schedule(val type: String, val minutes: Long? = null)

    @Serializable
    class Loop(
        val sessionId: String, val id: String, val prompt: String, val status: String,
        val schedule: Schedule, val createdAt: Long, val nextDueAt: Long? = null,
    )

    fun snapshot(expected: String, pending: Boolean = false): ModeSnapshot {
        if (sessionId != expected || loops.distinctBy { it.id }.size != loops.size) fail()
        val tasks = buildList {
            if (goal != null) {
                if (goal.sessionId != sessionId || goal.id.isBlank()) fail()
                when (goal.status) {
                    "active", "paused" -> add(ModeTask(sessionId, goal.id, Mode.GOAL, goal.objective, goal.status == "paused"))
                    "complete", "cleared" -> Unit
                    else -> fail()
                }
            }
            for (loop in loops.sortedWith(compareBy({ it.createdAt }, { it.id }))) {
                if (loop.sessionId != sessionId || loop.id.isBlank()) fail()
                val minutes = when (loop.schedule.type) {
                    "modelDecided" -> null
                    "fixedInterval" -> loop.schedule.minutes?.takeIf { it in 1L..UInt.MAX_VALUE.toLong() } ?: fail()
                    else -> fail()
                }
                when (loop.status) {
                    "active" -> add(ModeTask(sessionId, loop.id, Mode.LOOP, loop.prompt,
                        intervalMinutes = minutes, nextDueAt = loop.nextDueAt))
                    "stopped" -> Unit
                    else -> fail()
                }
            }
        }
        return ModeSnapshot(sessionId, tasks, pending)
    }
}

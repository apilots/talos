package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

@Serializable
enum class Mode { GOAL, LOOP }

enum class ModeAction { PAUSE, RESUME, CLEAR, STOP }

/** Only unfinished tasks appear in the session tray. A null Loop interval is model-decided. */
data class ModeTask(
    val sessionId: String,
    val id: String,
    val mode: Mode,
    val text: String,
    val paused: Boolean = false,
    val intervalMinutes: Long? = null,
    val nextDueAt: Long? = null,
) {
    val cancellation get() = if (mode == Mode.GOAL) ModeAction.CLEAR else ModeAction.STOP
    val toggle get() = when {
        mode == Mode.LOOP -> null
        paused -> ModeAction.RESUME
        else -> ModeAction.PAUSE
    }
}

data class ModeSnapshot(
    val sessionId: String,
    val tasks: List<ModeTask> = emptyList(),
    val pendingSettlement: Boolean = false,
) {
    fun canStart(mode: Mode) = !pendingSettlement && when (mode) {
        Mode.GOAL -> tasks.isEmpty()
        Mode.LOOP -> tasks.none { it.mode == Mode.GOAL }
    }
}

sealed interface ModeSubmission {
    data class Message(val activation: ModeActivation?) : ModeSubmission
    data object ClearGoal : ModeSubmission
    data class StopLoop(val id: String) : ModeSubmission
}

/** Preserve the resolved computer, path and prompt across retries of the same request. */
@Serializable
@ConsistentCopyVisibility
data class ModeActivation internal constructor(
    val nodeId: String,
    val mode: Mode,
    val path: String,
    val prompt: String,
)

fun encodeMode(activation: ModeActivation): String = wire.encodeToString(activation)

fun decodeMode(source: String): ModeActivation = decode<ModeActivation>(source).also {
    if (it.nodeId.isBlank() || it.path.isBlank() || it.prompt.isBlank()) fail()
}

internal fun JsonArrayBuilder.addMode(activation: ModeActivation, nodeId: String) {
    if (activation.nodeId != nodeId || activation.path.isBlank() || activation.prompt.isBlank()) fail(INVALID_REQUEST)
    addJsonObject {
        put("type", "skillSelection")
        put("name", activation.mode.name.lowercase())
        put("path", activation.path)
    }
    addJsonObject {
        put("type", "text")
        put("text", activation.prompt)
    }
}

interface ModeGateway {
    suspend fun modes(sessionId: String): ModeSnapshot = fail(UNAVAILABLE)
    suspend fun controlMode(task: ModeTask, action: ModeAction): ModeSnapshot = fail(UNAVAILABLE)
    suspend fun resolveMode(text: String, mode: Mode?): ModeSubmission = fail(UNAVAILABLE)
}

suspend fun ModeGateway.cancelMode(sessionId: String, submission: ModeSubmission): ModeSnapshot {
    if (submission is ModeSubmission.Message) fail(INVALID_REQUEST)
    val task = modes(sessionId).tasks.singleOrNull {
        when (submission) {
            ModeSubmission.ClearGoal -> it.mode == Mode.GOAL
            is ModeSubmission.StopLoop -> it.mode == Mode.LOOP && it.id == submission.id
            is ModeSubmission.Message -> false
        }
    } ?: fail(INVALID_REQUEST)
    if (task.sessionId != sessionId) fail()
    val result = controlMode(task, task.cancellation)
    if (!result.pendingSettlement && result.tasks.any { it.mode == task.mode && it.id == task.id }) fail()
    return result
}

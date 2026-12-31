package love.talos.sdk

import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.serialization.json.*

data class PendingAction internal constructor(
    val sessionId: String, val turnId: String, val actionId: String, val callId: String, val itemId: String?,
    val request: ActionRequest,
    // Compare structured parameters, including boundaries between paths, before submitting.
    private val parameters: JsonObject,
) {
    fun allows(answer: Answer): Boolean = when (answer) {
        is Answer.Decide -> request is ActionRequest.Sandbox && answer.decision in request.decisions
        is Answer.Select -> request is ActionRequest.Prompt && request.options.any { it.id == answer.id }
        is Answer.Text -> request is ActionRequest.Prompt && !request.permission &&
            answer.text.isNotBlank() && answer.text.toByteArray().size <= 4096
        Answer.Cancel -> request is ActionRequest.Prompt && request.permission
    }
}

sealed interface Answer {
    data class Decide(val decision: Decision) : Answer
    data class Select(val id: String) : Answer
    data class Text(val text: String) : Answer
    data object Cancel : Answer
}

enum class Decision(internal val code: String) { ALLOW("allowOnce"), DENY("deny"), CANCEL("cancel") }
enum class ApprovalReason { SESSION, NETWORK, FILE, BYPASS, RISKY }
enum class ScopeKind { READ, WRITE, NETWORK, COMMAND, SEND, FORWARD }

sealed interface ActionRequest {
    data class Sandbox(
        val tool: String, val reason: ApprovalReason, val kind: ScopeKind, val content: String,
        val directory: String?, val risk: String?, val decisions: List<Decision>,
    ) : ActionRequest
    data class Prompt(
        val permission: Boolean, val title: String, val detail: String, val options: List<Option>,
    ) : ActionRequest
    data class Option(val id: String, val label: String, val detail: String)
}

// Unknown presentations must not become generic Allow buttons.
internal fun pendingAction(session: String, turn: String, input: JsonObject): PendingAction? {
    if (input.string("type") != "userAction") return null
    return try {
        val action = input.obj("action")
        if (action.string("state") != "pending") return null
        val params = action.obj("params")
        val body = params.obj("params")
        val request = when (params.string("type")) {
            "sandboxApproval" -> body.sandbox()
            "externalPermission" -> body.prompt(true)
            "question" -> body.prompt(false)
            else -> return null
        }
        PendingAction(session, turn, action.required("actionId"), action.required("callId"),
            action.string("itemId"), request, params)
    } catch (_: TalosException) { null }
}

private fun JsonObject.array(key: String) = this[key] as? JsonArray ?: fail()
private fun JsonElement.value() = (this as? JsonPrimitive)?.takeIf { it.isString && it.content.isNotBlank() }?.content ?: fail()

private fun JsonObject.sandbox(): ActionRequest.Sandbox {
    val decisions = array("availableDecisions").map { item ->
        Decision.entries.singleOrNull { it.code == item.value() } ?: fail()
    }
    if (decisions.isEmpty() || decisions.distinct().size != decisions.size) fail()
    val reason = when (string("reason")) {
        "sessionCommunication" -> ApprovalReason.SESSION
        "networkAccess" -> ApprovalReason.NETWORK
        "fileSystemAccessOutsideWorkspace" -> ApprovalReason.FILE
        "sandboxBypass" -> ApprovalReason.BYPASS
        "riskyCommand" -> ApprovalReason.RISKY
        else -> fail()
    }
    val p = obj("presentation")
    val (kind, content) = when (p.string("type")) {
        "command" -> ScopeKind.COMMAND to p.required("command")
        "network" -> ScopeKind.NETWORK to p.required("scope")
        "fileSystem" -> {
            val kind = when (p.string("operation")) {
                "read" -> ScopeKind.READ
                "write" -> ScopeKind.WRITE
                else -> fail()
            }
            kind to p.array("paths").ifEmpty { fail() }.joinToString("\n") { it.value() }
        }
        "sessionSend" -> {
            val target = p.required("sessionId")
            val input = p.obj("input")
            when (input.string("type")) {
                "text" -> ScopeKind.SEND to (target + "\n" + input.required("text"))
                "forward" -> {
                    val turn = input.obj("turn")
                    ScopeKind.FORWARD to listOf(turn.required("sessionId"), turn.required("turnId"),
                        input.required("messageId")).joinToString("\n", postfix = "\n→ $target")
                }
                else -> fail()
            }
        }
        else -> fail()
    }
    return ActionRequest.Sandbox(required("toolName"), reason, kind, content,
        if (kind == ScopeKind.COMMAND) p.required("cwd") else null, p.string("riskSummary"), decisions)
}

private fun JsonObject.prompt(permission: Boolean): ActionRequest.Prompt {
    val options = array("options").map { item ->
        val option = item as? JsonObject ?: fail()
        val detail = if (permission) {
            option.required("kind").also {
                if (it !in setOf("allowOnce", "rejectOnce", "allowAlways", "rejectAlways", "unknown")) fail()
            }
        } else option.string("description") ?: fail()
        ActionRequest.Option(option.required("id"), option.required("label"), detail)
    }
    if (options.distinctBy { it.id }.size != options.size) fail()
    if (!permission) return ActionRequest.Prompt(false, string("header") ?: "", required("question"), options)
    val subject = if (this["subject"] == null || this["subject"] == JsonNull) null else obj("subject")
    val detail = when (subject?.required("type")) {
        null -> null
        "command" -> listOfNotNull(subject.required("command"), subject.required("cwd"),
            subject.string("toolCallId"), subject.string("terminalId")).joinToString("\n")
        "toolCall" -> listOfNotNull(subject.string("title"), subject.required("callId")).joinToString("\n")
        "other" -> subject.required("kind")
        else -> fail()
    }
    return ActionRequest.Prompt(true, required("title"), listOfNotNull(detail, string("description")).joinToString("\n"), options)
}

internal suspend fun Transport.respond(action: PendingAction, answer: Answer) {
    fun invalid(): Nothing = fail(TalosException.Reason.INVALID_REQUEST)
    if (!action.allows(answer) || action.sessionId in setOf("", ".", "..")) invalid()
    val active = get("v1/sessions/${segment(action.sessionId)}/active-turn").read<Current>().activeTurn ?: invalid()
    val turn = active.identity
    if (turn.sessionId != action.sessionId || turn.turnId != action.turnId ||
        active.cancellationRequested || active.state != "waitingForInput" ||
        active.pendingInput?.let { pendingAction(turn.sessionId, turn.turnId, it) } != action) invalid()
    val identity = buildJsonObject { put("sessionId", turn.sessionId); put("turnId", turn.turnId) }
    val body = buildJsonObject {
        put("identity", identity)
        put("clientRequestId", JsonNull)
        putJsonObject("input") {
            put("type", "userActionResponse")
            put("actionId", action.actionId)
            putJsonObject("response") {
                val request = action.request
                if (answer is Answer.Decide) {
                    put("type", "sandboxApproval")
                    put("response", answer.decision.code)
                } else {
                    put("type", if (request is ActionRequest.Prompt && request.permission) "externalPermission" else "question")
                    putJsonObject("response") {
                        when (answer) {
                            is Answer.Select -> { put("type", "selectedOption"); put("optionId", answer.id) }
                            is Answer.Text -> { put("type", "freeForm"); put("text", answer.text) }
                            Answer.Cancel -> put("type", "cancelled")
                            else -> invalid()
                        }
                    }
                }
            }
        }
    }
    currentCoroutineContext().ensureActive()
    val ack = post("v1/turns/input", body)
    if (ack.obj("identity") != identity || ack.required("messageId") != "msg_action_${action.actionId}") fail()
    ack.required("requestId")
}

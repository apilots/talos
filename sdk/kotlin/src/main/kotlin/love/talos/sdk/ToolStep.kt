package love.talos.sdk

import kotlinx.serialization.json.*
import kotlin.math.roundToLong

data class ToolStep(
    val callId: String,
    val tool: String,
    val state: State,
    val input: String?,
    val output: String?,
    val exitCode: Long?,
    val durationMs: Long?,
    val attachments: List<Attachment>,
    val fileOffset: Long? = null,
) : ActivityItem {
    enum class State { QUEUED, RUNNING, WAITING, COMPLETED, FAILED, CANCELLED, UNKNOWN }
}

// Match the Swift SDK's preview policy. Do not stringify opaque arguments, stderr,
// provider errors or arbitrary JSON. Reject sensitive previews as a unit.
private val sensitive = Regex(
    """authorization|cookie|xox[baprs]-|github_pat_|bearer\s|password|passwd|passphrase|secret|token|api[-_ ]?key|private[-_ ]?key|credential|://[^\s/]+@|sk-[a-z0-9_-]{12}|gh[pousr]_|AKIA[A-Z0-9]{16}|eyJ[\w-]+\.[\w-]+|\.env\b|--?u\s+\S+:""",
    RegexOption.IGNORE_CASE,
)

internal fun preview(value: String?, truncated: Boolean = false): String? {
    if (value.isNullOrBlank() || sensitive.containsMatchIn(value)) return null
    return value.take(4096) + if (truncated || value.length > 4096) "\n…" else ""
}

private fun JsonObject?.objects(key: String) = (this?.get(key) as? JsonArray).orEmpty().filterIsInstance<JsonObject>()
private fun JsonObject.flag(key: String) = (this[key] as? JsonPrimitive)?.booleanOrNull

internal class ToolProgress(data: JsonObject?) {
    private var status: String? = null
    var stdout: String? = ""
        private set
    val display get() = if (stdout == "") status else stdout

    init { data.objects("progress").forEach(::observe) }

    fun observe(chunk: JsonObject) {
        val text = chunk.string("text") ?: return
        when (chunk.string("kind")) {
            "status" -> status = preview(text)
            "stdout" -> {
                // Keep checking across chunk boundaries. Never resume a rejected stream.
                val before = stdout ?: return
                if (before.length <= 4096 && text.isNotEmpty()) {
                    val joined = before + text
                    stdout = if (sensitive.containsMatchIn(joined)) null
                        else joined.take(4096) + if (joined.length > 4096) "\n…" else ""
                }
            }
        }
    }
}

private fun JsonObject.input(name: String): String? {
    val arguments = this["arguments"] as? JsonObject ?: return null
    if (arguments.string("state") != "complete") return null
    val value = arguments["value"] as? JsonObject ?: return null
    val keys = when (name.lowercase()) {
        "bash", "shell", "exec", "command" -> listOf("command", "cmd")
        "read", "write", "edit" -> listOf("path", "file_path", "file")
        "grep", "search" -> listOf("pattern", "query")
        "glob" -> listOf("pattern", "glob")
        "toolsearch", "tool_search" -> listOf("query")
        "websearch", "web_search", "webfetch", "web_fetch" -> listOf("url", "domain", "query")
        else -> return null
    }
    return preview(keys.firstNotNullOfOrNull(value::string))
}

private fun JsonObject.subagentMessage(): String? {
    val envelope = this["result"] as? JsonObject ?: return null
    if (envelope.string("operation") != "sendMessage") return null
    val result = envelope["result"] as? JsonObject ?: return null
    if (result.flag("accepted") != true) return null
    val child = result["subagent"] as? JsonObject ?: return null
    val path = child.string("path") ?: return null
    val turn = result["turn"] as? JsonObject ?: return null
    val recipient = turn.string("sessionId") ?: return null
    val parent = (child["parent"] as? JsonObject)?.string("sessionId")
    if (recipient != parent && recipient != child.string("sessionId")) return null
    return buildList {
        add(if (recipient == parent) "Sent message to parent" else "Message accepted by $path")
        add(if (recipient == parent) "from: $path" else "agent: $path")
        result.string("providerKind")?.let { add("provider: $it") }
        result.string("boundAgentId")?.let { add("agent id: $it") }
        add("session: $recipient")
        turn.string("turnId")?.let { add("turn: $it") }
    }.joinToString("\n")
}

private fun JsonObject.display(tool: String): String? = when (string("type")) {
    "subagent_result" -> subagentMessage()
    "text" -> string("text")
    "progress" -> string("message")
    "bash_output" -> string("stdout")
    "file_read" -> listOfNotNull(string("path"), string("content")).joinToString("\n")
    "web_reference" -> listOf("title", "source_domain", "url", "snippet").mapNotNull(::string).joinToString("\n")
    "search_results" -> objects("matches").joinToString("\n") {
        listOfNotNull(it.string("path"), it.number("line"), it.string("text")).joinToString(":")
    }
    "json" -> if (tool == "ToolSearch" || tool == "tool_search")
        (this["value"] as? JsonObject).objects("matches").joinToString("\n") {
            listOfNotNull(it.string("public_name"), it.string("description")).joinToString(" · ")
        } else null
    "diff" -> objects("files").joinToString("\n") { file ->
        buildList {
            file.string("path")?.let { add(it) }
            for (hunk in file.objects("hunks")) for (line in hunk.objects("lines")) {
                val sign = when (line.string("kind")) {
                    "added" -> "+ "
                    "removed" -> "- "
                    "context" -> "  "
                    else -> continue
                }
                line.string("text")?.let { add(sign + it) }
            }
            if (file.flag("truncated") == true) add("…")
        }.joinToString("\n")
    }
    else -> null
}

// Parallel results can arrive in another message and in a different order.
internal class ToolIndex(messages: Collection<WireMessage>, private val live: Boolean) {
    private val calls = mutableMapOf<String, Block>()
    private val results = mutableMapOf<String, JsonObject>()

    init {
        for (message in messages) {
            if (message.role != "agent" && message.role != "tool") continue
            for (block in message.blocks) {
                val data = block.data ?: continue
                val id = data.string("callId")?.takeIf { it.isNotBlank() } ?: continue
                when (block.type) {
                    "toolCall" -> calls[id] = block
                    "toolResult" -> results[id] = data
                }
            }
        }
    }

    fun take(block: Block): ToolStep? {
        val id = block.data?.string("callId") ?: return null
        val call = calls.remove(id)
        val result = results.remove(id)
        if (call == null && result == null) return null
        val name = preview(call?.data?.string("name") ?: result?.string("toolName")).orEmpty()
        val parts = result.objects("content")
        val commands = parts.filter { it.string("type") == "bash_output" }
        val command = commands.lastOrNull()
        val state = when {
            result == null -> when {
                call?.status == "failed" -> ToolStep.State.FAILED
                call?.status == "cancelled" -> ToolStep.State.CANCELLED
                !live -> ToolStep.State.UNKNOWN
                call?.status == "waitingForInput" -> ToolStep.State.WAITING
                call?.status == "queued" -> ToolStep.State.QUEUED
                else -> ToolStep.State.RUNNING
            }
            result.flag("isError") != false -> ToolStep.State.FAILED
            else -> when (command?.string("status")) {
                "failed", "timed_out" -> ToolStep.State.FAILED
                "cancelled" -> ToolStep.State.CANCELLED
                "queued" -> ToolStep.State.QUEUED
                "running" -> ToolStep.State.RUNNING
                else -> ToolStep.State.COMPLETED
            }
        }
        val output = when {
            state == ToolStep.State.FAILED -> null
            result == null -> call?.progress?.display
            else -> {
                val body = commands.ifEmpty { parts }.mapNotNull { it.display(name) }.joinToString("\n")
                if (command != null && body.isEmpty()) call?.progress?.stdout?.ifEmpty { null }
                else preview(body, parts.any {
                    it.flag("truncated") == true || it.flag("more_available") == true || it.flag("partial") == true
                })
            }
        }
        val metrics = result?.get("metrics") as? JsonObject
        val duration = (metrics?.get("executionDurationMs") as? JsonPrimitive)?.doubleOrNull
            ?.takeIf { it >= 0 && it < Long.MAX_VALUE.toDouble() }?.roundToLong()
        val files = if (state != ToolStep.State.COMPLETED) emptyList() else parts.mapNotNull {
            if (it.string("type") == "image") it.string("fileId")?.let { id -> Attachment(id) } else null
        }.distinct()
        val offset = parts.singleOrNull()?.takeIf {
            it.string("type") == "file_read" && it.string("path") != null
        }?.number("offset")?.takeIf { it in 0..Long.MAX_VALUE - 4096 }
        return ToolStep(id, name, state, call?.data?.input(name), output, command.number("exit_code"), duration, files, offset)
    }
}

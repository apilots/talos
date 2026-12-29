package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject

@Serializable
internal class Identity(val sessionId: String, val turnId: String) {
    fun checked(session: String): String {
        if (sessionId != session || turnId.isBlank()) fail()
        return turnId
    }
}

@Serializable
internal class History(
    val historyGeneration: Long? = null,
    val data: List<Completed>,
    val lastStableEventId: String? = null,
)

@Serializable
internal class Completed(val identity: Identity, val completedEventSeq: Long, val result: Result) {
    @Serializable
    class Result(val status: String, val result: Output)

    @Serializable
    class Output(val messages: List<WireMessage>, val failure: Failure? = null)

    @Serializable
    class Failure(val error: Error? = null)

    @Serializable
    class Error(val code: String? = null)
}

@Serializable
internal class Current(
    val historyGeneration: Long? = null,
    val lastCompletedEventSeq: Long,
    val activeTurn: Active? = null,
)

@Serializable
internal class Active(
    val identity: Identity,
    val state: String,
    val cancellationRequested: Boolean = false,
    val messages: List<WireMessage>,
    val lastEventId: String,
    val lastEventSeq: Long,
)

@Serializable
internal class WireMessage(
    val turnId: String,
    val messageId: String,
    val role: String,
    val blocks: MutableList<Block>,
) {
    fun visible(expected: String): Message? {
        if (turnId != expected || messageId.isBlank()) fail()
        val text = blocks.mapNotNull { block ->
            when {
                role == "user" && block.type == "userContent" && block.content.obj("data").string("type") == "text" ->
                    block.content.obj("data").string("text")
                role == "agent" && block.type == "assistantText" -> block.text
                else -> null
            }
        }.joinToString("\n")
        if (text.isEmpty()) return null
        return Message("${turnId.length}:$turnId:$messageId", turnId, role == "user", text)
    }
}

@Serializable
internal class Block(val blockId: String, val content: JsonObject) {
    val type: String get() = content.required("type")
    @kotlinx.serialization.Transient
    var text: String? = if (type == "assistantText") content.obj("data").string("text") ?: fail() else null
}

@Serializable
internal class Record(val eventId: String, val eventSeq: Long, val event: JsonObject)

internal class Projection private constructor(
    private val sessionId: String,
    private val history: List<Message>,
    private val completedTurnIds: Set<String>,
    private val active: Active?,
    private val failed: Boolean,
    private val interrupted: Boolean,
    var sequence: Long,
    var cursor: String?,
) {
    private val live = active?.messages.orEmpty().associateByTo(linkedMapOf()) { it.messageId }
    val running get() = active != null

    companion object {
        fun combine(id: String, page: History, current: Current): Projection? {
            if (page.historyGeneration != current.historyGeneration) return null
            val ordered = page.data.sortedBy { it.completedEventSeq }
            val stable = ordered.lastOrNull()?.completedEventSeq ?: 0L
            if (stable < current.lastCompletedEventSeq) return null
            val completedTurnIds = ordered.mapTo(linkedSetOf()) { it.identity.checked(id) }
            val history = ordered.flatMap { turn ->
                turn.result.result.messages.mapNotNull { it.visible(turn.identity.turnId) }
            }
            val active = current.activeTurn?.takeUnless { it.identity.checked(id) in completedTurnIds }
            if (active != null && active.lastEventSeq <= stable) return null
            val last = ordered.lastOrNull()?.result
            val interrupted = last?.result?.failure?.error?.code == "cancelled"
            return Projection(
                id, history, completedTurnIds, active, last?.status == "failed" && !interrupted, interrupted,
                active?.lastEventSeq ?: stable, active?.lastEventId ?: page.lastStableEventId,
            )
        }
    }

    fun snapshot(): Snapshot {
        val turnId = active?.identity?.turnId
        val messages = if (turnId == null) history else history + live.values.mapNotNull { it.visible(turnId) }
        val cancelling = active?.cancellationRequested == true || active?.state == "cancelling"
        return Snapshot(
            messages, turnId, active?.state == "waitingForInput" && !cancelling,
            cancelling, failed && !running, completedTurnIds, interrupted && !running,
        )
    }

    enum class Change { IGNORE, PUBLISH, GAP, RELOAD }

    fun apply(record: Record): Change {
        if (record.eventSeq <= sequence) return Change.IGNORE
        if (record.eventSeq != sequence + 1) return Change.GAP
        if (record.eventId.isBlank()) fail()
        val change = if (record.event.required("type") == "agent") {
            val agent = record.event.obj("data")
            val turn = agent.obj("identity").read<Identity>().checked(sessionId)
            if (turn != active?.identity?.turnId) return Change.RELOAD
            update(agent.obj("payload"), turn)
        } else Change.IGNORE
        if (change != Change.RELOAD) {
            sequence = record.eventSeq
            cursor = record.eventId
        }
        return change
    }

    private fun update(payload: JsonObject, turn: String): Change {
        when (val type = payload.required("type")) {
            "turnStarted", "turnCompleted", "turnFailed", "waitingForInput" -> return Change.RELOAD
            "messageStarted", "messageSnapshot", "messageCompleted" -> {
                val data = payload.obj("data")
                val message = (if (type == "messageStarted") data.obj("message") else data).read<WireMessage>()
                if (message.turnId != turn) fail()
                live[message.messageId] = message
            }
            "messageBlockStarted", "messageBlockCompleted", "messageBlockDelta" -> {
                val data = payload.obj("data")
                val blocks = live[data.required("messageId")]?.blocks ?: return Change.RELOAD
                if (type == "messageBlockDelta") {
                    val delta = data.obj("delta")
                    if (delta.required("type") != "text") return Change.IGNORE
                    val block = blocks.find { it.blockId == data.required("blockId") } ?: return Change.RELOAD
                    val text = block.text ?: return Change.IGNORE
                    block.text = text + (delta.string("data") ?: fail())
                } else {
                    val block = data.obj("block").read<Block>()
                    val index = blocks.indexOfFirst { it.blockId == block.blockId }
                    if (index < 0) blocks.add(block) else blocks[index] = block
                }
            }
            else -> return Change.IGNORE
        }
        return Change.PUBLISH
    }
}

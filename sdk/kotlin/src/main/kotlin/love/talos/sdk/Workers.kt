package love.talos.sdk

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import java.util.UUID

interface WorkerGateway {
    suspend fun sideChats(sessionId: String): List<SideChat> = fail(UNAVAILABLE)
    suspend fun subagents(sessionId: String): List<SessionChild> = fail(UNAVAILABLE)
    suspend fun swarms(sessionId: String): List<SessionSwarm> = fail(UNAVAILABLE)
    suspend fun swarmBoard(sessionId: String, taskId: String, before: Long? = null): SwarmBoard = fail(UNAVAILABLE)
    suspend fun decideSwarm(
        sessionId: String, task: SessionSwarm, action: SwarmAction, requestId: UUID,
    ): SessionSwarm = fail(UNAVAILABLE)
}

data class SideChat(
    val id: String, val title: String, val status: SessionChild.Status, val statusAt: Long,
    val model: String, val provider: String, val effort: String?, val permission: String,
)

data class SessionChild(val id: String, val path: String, val status: Status, val statusAt: Long) {
    @Serializable
    enum class Status(val active: Boolean = false) {
        @SerialName("running") RUNNING(true),
        @SerialName("waitingUserAction") WAITING(true),
        @SerialName("cancelling") CANCELLING(true),
        @SerialName("completed") COMPLETED,
        @SerialName("failed") FAILED,
        @SerialName("interrupted") INTERRUPTED,
    }
}

@Serializable
private class ChildPage(val data: List<Row>, val nextCursor: String? = null) {
    @Serializable
    class Row(val subagent: Reference, val status: SessionChild.Status, val statusAt: Long,
              val side: JsonObject? = null, val modelSelection: JsonObject? = null)
    @Serializable
    class Reference(val sessionId: String, val path: String, val parent: Identity? = null)
}

@Serializable
private class Swarms(val enabled: Boolean, val tasks: List<SessionSwarm>)

internal class ComputerWorkers(private val http: Transport) : WorkerGateway {
    override suspend fun subagents(sessionId: String) = children(sessionId, false).map {
        SessionChild(it.subagent.sessionId, it.subagent.path, it.status, it.statusAt)
    }

    override suspend fun sideChats(sessionId: String) = children(sessionId, true).map {
        val side = it.side ?: fail()
        val selection = it.modelSelection ?: fail()
        val model = selection.obj("modelRef")
        val permission = side.required("effectiveMode")
        if (permission !in knownPermissions) fail()
        SideChat(it.subagent.sessionId, side.required("title"), it.status, it.statusAt,
            model.required("id"), model.required("provider"), selection.string("reasoningEffort"), permission)
    }

    private suspend fun children(sessionId: String, sides: Boolean): List<ChildPage.Row> {
        if (!validSession(sessionId)) fail(INVALID_REQUEST)
        val cursors = mutableSetOf<String>()
        val children = mutableMapOf<String, ChildPage.Row>()
        var cursor: String? = null
        do {
            val page = http.api.sessionSubagents(queryParams("sessionId" to sessionId, "limit" to "32", "cursor" to cursor,
                "sides" to "true".takeIf { sides })).read<ChildPage>()
            for (row in page.data) {
                val id = row.subagent.sessionId
                if (!validSession(id) || id == sessionId) fail()
                if (sides != (row.side != null)) fail()
                if (sides) (row.subagent.parent ?: fail()).checked(sessionId)
                children.getOrPut(id) { row }
            }
            cursor = page.nextCursor
            if (cursor != null && (cursor.isBlank() || !cursors.add(cursor))) fail()
        } while (cursor != null)
        return children.values.toList()
    }

    private fun validSession(id: String) = id.isNotBlank() && id != "." && id != ".."

    private suspend fun call(
        sessionId: String, method: String, params: JsonObjectBuilder.() -> Unit = {},
    ): JsonObject {
        if (!validSession(sessionId)) fail(INVALID_REQUEST)
        return http.api.call(method, buildJsonObject {
            put("sessionId", sessionId)
            params()
        })
    }

    override suspend fun swarms(sessionId: String): List<SessionSwarm> {
        val response = call(sessionId, "swarm/list").read<Swarms>()
        if (!response.enabled) return emptyList()
        val ids = mutableSetOf<String>()
        for (task in response.tasks) {
            if (!ids.add(task.taskId)) fail()
            task.validate()
        }
        return response.tasks
    }

    override suspend fun swarmBoard(sessionId: String, taskId: String, before: Long?): SwarmBoard {
        if (taskId.isBlank() || (before != null && before <= 0)) fail(INVALID_REQUEST)
        val board = call(sessionId, "swarm/board/list") {
            put("taskId", taskId)
            putJsonObject("page") {
                put("limit", 10)
                put("afterSeq", JsonNull)
                put("beforeSeq", JsonPrimitive(before))
            }
        }.read<SwarmBoard>()
        if (board.latestSeq < 0 || board.posts.size > 10 || (board.hasMore && board.posts.isEmpty())) fail()
        var previous = 0L
        for (post in board.posts) {
            if (post.seq <= previous || post.seq > board.latestSeq || (before != null && post.seq >= before)) fail()
            previous = post.seq
        }
        return board
    }

    override suspend fun decideSwarm(
        sessionId: String, task: SessionSwarm, action: SwarmAction, requestId: UUID,
    ): SessionSwarm {
        val pending = task.status == SessionSwarm.Status.PENDING
        if (task.taskId.isBlank() || !task.status.isLive || (!pending && action != SwarmAction.Cancel)) {
            fail(INVALID_REQUEST)
        }
        val command = when (action) {
            SwarmAction.Confirm -> JsonPrimitive("confirm")
            SwarmAction.Cancel -> JsonPrimitive("cancel")
            is SwarmAction.Edit -> {
                if (!action.plan.hasValidText) fail(INVALID_REQUEST)
                buildJsonObject { put("edit", wire.encodeToJsonElement(action.plan)) }
            }
        }
        val receipt = call(sessionId, "swarm/decide") {
            putJsonObject("decision") {
                put("taskId", task.taskId)
                put("action", command)
                put("clientRequestId", requestId.toString())
                put("expectedRevision", wire.encodeToJsonElement(task.revision))
            }
        }.read<SessionSwarm>()
        if (receipt.taskId != task.taskId) fail()
        receipt.validate()
        return receipt
    }
}

package love.talos.sdk

import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

data class SessionActionState(
    val title: String,
    val pinned: Boolean,
    val canFork: Boolean,
    val contextWindowTokens: Long? = null,
    val contextUsedTokens: Long? = null,
    val sessionTotalTokens: Long? = null,
    val modelId: String? = null,
    val permission: String? = null,
)

interface SessionManagement {
    suspend fun pinnedSessions(projectId: String? = null): List<SessionSummary> = fail(UNAVAILABLE)
    suspend fun sessionActions(sessionId: String, projectId: String? = null): SessionActionState = fail(UNAVAILABLE)
    suspend fun forkSession(sessionId: String, projectId: String?, turnId: String, requestId: String): String = fail(UNAVAILABLE)
    suspend fun renameSession(sessionId: String, title: String, projectId: String? = null): String = fail(UNAVAILABLE)
    suspend fun setPinned(sessionId: String, pinned: Boolean): Unit = fail(UNAVAILABLE)
    suspend fun deleteSession(sessionId: String): Unit = fail(UNAVAILABLE)
}

/** Retry with the same request ID if the fork or its readback is interrupted. */
suspend fun Gateway.forkSessionSummary(
    sessionId: String, projectId: String?, turnId: String, requestId: String,
): SessionSummary {
    val child = forkSession(sessionId, projectId, turnId, requestId)
    currentCoroutineContext().ensureActive()
    val branch = workspaceSession(child)
    if (branch.id != child || child == sessionId || branch.projectId != projectId) fail(FORBIDDEN)
    return branch
}

internal class ComputerSessions(private val http: Transport) : SessionManagement {
    private val node get() = http.nodeId ?: fail(INVALID_REQUEST)

    override suspend fun pinnedSessions(projectId: String?): List<SessionSummary> {
        if (projectId?.isBlank() == true) fail(INVALID_REQUEST)
        val sessions = linkedMapOf<String, SessionSummary>()
        val cursors = mutableSetOf<String>()
        var cursor: String? = null
        do {
            currentCoroutineContext().ensureActive()
            val page = http.api.sessionList(queryParams("after" to cursor, "limit" to "50", "nodeId" to node,
                "pinned" to "true", "projectId" to projectId)).read<Rows>()
            for (row in page.sessions) {
                if (row.userId != http.userId || row.nodeId != node ||
                    (projectId != null && row.projectId != projectId)) fail(FORBIDDEN)
                if (row.boundAgentId != null || row.sessionKind != "standard") continue
                if (row.pinned != true || !row.id.validComponent() || row.projectId?.isBlank() == true) fail()
                sessions.putIfAbsent(row.id, SessionSummary(row.id, row.title, row.lastActivity, row.hasActiveTurn,
                    row.providerKind, row.projectId, pinned = true))
            }
            cursor = page.nextCursor
            if (cursor != null && (cursor.isBlank() || !cursors.add(cursor))) fail()
        } while (cursor != null)
        return sessions.values.toList()
    }

    private fun JsonObject.owned(id: String? = null): JsonObject {
        if (required("userId") != http.userId || required("nodeId") != node ||
            (get("boundAgentId") ?: JsonNull) != JsonNull) fail(FORBIDDEN)
        if (id != null && required("id") != id) fail()
        return this
    }

    private fun JsonObject.inProject(projectId: String?): JsonObject {
        if ((get("projectId") ?: JsonNull) != JsonPrimitive(projectId)) fail(FORBIDDEN)
        return this
    }

    override suspend fun sessionActions(sessionId: String, projectId: String?): SessionActionState {
        val row = http.api.sessionGet(sessionParams(sessionId, passive = true)).obj("session").owned(sessionId).inProject(projectId)
        val usage = row["usage"] as? JsonObject
        val context = usage?.get("context") as? JsonObject
        val canFork = row.required("sessionKind") == "standard" && (row.obj("modelSelection")["agentOptions"] ?: JsonNull) == JsonNull
        return SessionActionState(row.string("title") ?: fail(), (row["pinned"] as? JsonPrimitive)?.booleanOrNull ?: fail(),
            canFork, context.number("contextWindowTokens"), context.number("usedTokens"),
            (usage?.get("tokens") as? JsonObject).number("total_tokens"),
            (row.obj("modelSelection")["modelRef"] as? JsonObject)?.string("id"),
            row.string("effectiveMode")?.takeIf { it in knownPermissions })
    }

    override suspend fun forkSession(sessionId: String, projectId: String?, turnId: String, requestId: String): String {
        if (turnId.isBlank() || requestId.isBlank()) fail(INVALID_REQUEST)
        if (!sessionId.validComponent()) fail(INVALID_REQUEST)
        val child = http.api.sessionFork(buildJsonObject {
            put("sessionId", sessionId)
            put("atTurnId", turnId)
            put("requestId", requestId)
        }).owned().inProject(projectId)
        if (child.required("sessionKind") != "standard") fail(FORBIDDEN)
        return child.required("id").takeIf { it != sessionId && it.validComponent() } ?: fail()
    }

    override suspend fun renameSession(sessionId: String, title: String, projectId: String?): String {
        val name = title.trim()
        if (name.isEmpty() || name == "Untitled Session") fail(INVALID_REQUEST)
        sessionActions(sessionId, projectId)
        currentCoroutineContext().ensureActive()
        val row = http.api.sessionPatch(buildJsonObject {
            put("sessionId", sessionId)
            put("title", name)
        }).obj("session").owned(sessionId).inProject(projectId)
        return row.required("title").takeIf { it == name } ?: fail()
    }

    override suspend fun setPinned(sessionId: String, pinned: Boolean) {
        if (!sessionId.validComponent()) fail(INVALID_REQUEST)
        val row = http.api.sessionPatch(buildJsonObject {
            put("sessionId", sessionId)
            put("pinned", pinned)
        }).obj("session").owned(sessionId)
        if (row["pinned"] != JsonPrimitive(pinned)) fail()
    }

    override suspend fun deleteSession(sessionId: String) {
        if (http.api.sessionDelete(sessionParams(sessionId))["success"] != JsonPrimitive(true)) fail()
    }
}

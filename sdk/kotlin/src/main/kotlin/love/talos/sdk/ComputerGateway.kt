package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

@Serializable
private class Rows(val sessions: List<Row>, val nextCursor: String? = null)

@Serializable
private class Row(
    val id: String,
    val userId: String,
    val nodeId: String,
    val boundAgentId: String? = null,
    val sessionKind: String = "standard",
    val title: String,
    val lastActivity: Long,
    val hasActiveTurn: Boolean,
    val providerKind: String,
)

internal class ComputerGateway(
    private val http: Transport,
    private val userId: String,
    private val nodeId: String,
) : Gateway {
    override suspend fun recent(cursor: String?): SessionPage {
        val query = mapOf("nodeId" to nodeId, "withoutProject" to "true", "limit" to "20", "after" to cursor)
        val page = http.get("v1/sessions", query).read<Rows>()
        val rows = page.sessions.mapNotNull {
            if (it.userId != userId || it.nodeId != nodeId) fail(FORBIDDEN)
            if (it.boundAgentId != null || it.sessionKind != "standard") return@mapNotNull null
            validateSession(it.id)
            SessionSummary(it.id, it.title, it.lastActivity, it.hasActiveTurn, it.providerKind)
        }
        if (page.nextCursor != null && (page.nextCursor.isBlank() || page.nextCursor == cursor)) fail()
        return SessionPage(rows, page.nextCursor)
    }

    override suspend fun snapshot(sessionId: String) = timeline(sessionId).load().snapshot()

    override fun observe(sessionId: String) = timeline(sessionId).observe()

    private fun timeline(sessionId: String): Timeline {
        validateSession(sessionId)
        return Timeline(http, sessionId, "v1/sessions/${http.segment(sessionId)}")
    }

    private fun validateSession(sessionId: String) {
        if (sessionId.isBlank() || sessionId == "." || sessionId == "..") fail(INVALID_REQUEST)
    }

    override suspend fun send(sessionId: String, requestId: String, text: String, newSession: Boolean): Admission {
        validateSession(sessionId)
        if (text.isBlank()) fail(INVALID_REQUEST)
        val body = buildJsonObject {
            put("nodeId", nodeId)
            put("sessionId", sessionId)
            put("clientRequestId", requestId)
            if (newSession) put("providerKind", "kernel")
            put("modelSelection", JsonNull)
            put("userPermissionMode", JsonNull)
            putJsonObject("input") {
                putJsonArray("content") {
                    addJsonObject {
                        put("type", "text")
                        put("text", text)
                    }
                }
            }
        }
        val ack = http.post("v1/turns/start", body, requestId)
        if (ack.required("sessionId") != sessionId) fail()
        val status = when (ack.required("status")) {
            "pending" -> AdmissionStatus.PENDING
            "accepted" -> AdmissionStatus.ACCEPTED
            "failed" -> AdmissionStatus.FAILED
            "failedNoFirstEvent" -> AdmissionStatus.FAILED_NO_FIRST_EVENT
            else -> fail()
        }
        return Admission(ack.required("turnId"), status)
    }

    override suspend fun stop(sessionId: String, turnId: String): StopOutcome {
        validateSession(sessionId)
        if (turnId.isBlank()) fail(INVALID_REQUEST)
        val target = buildJsonObject {
            put("sessionId", sessionId)
            put("turnId", turnId)
        }
        val ack = http.post("v1/turns/interrupt", buildJsonObject { put("identity", target) })
        if (ack.obj("identity") != target) fail()
        return when (ack.obj("outcome").required("type")) {
            "cancelled" -> StopOutcome.CANCELLED
            "completed" -> StopOutcome.COMPLETED
            "cleanupUnconfirmed" -> StopOutcome.CLEANUP_UNCONFIRMED
            else -> fail()
        }
    }
}

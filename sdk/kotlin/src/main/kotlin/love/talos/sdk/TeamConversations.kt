package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

@Serializable
private class MemberWork(val sessions: List<WorkRow>, val nextCursor: String? = null)

@Serializable
private class WorkRow(
    val id: String, val title: String, val userId: String, val nodeId: String, val boundAgentId: String,
    val sessionKind: String, val providerKind: String, val lastActivity: Long, val hasActiveTurn: Boolean,
)

@Serializable
private class Exchange(val items: List<TeamMessage>)

internal abstract class TeamConversations(private val transport: Transport) : TeamGateway {
    protected val node get() = transport.nodeId ?: fail(INVALID_REQUEST)

    protected fun checked(member: TeamMember): TeamMember {
        if (member.agentRef.nodeId != node || (member.metadata != null && member.metadata.agentRef != member.agentRef)) {
            fail(FORBIDDEN)
        }
        if (!member.id.validComponent() || member.role !in setOf("member", "leader") || member.teamId.isBlank() ||
            member.conversationSessionId?.validComponent() == false || member.definitionRevision < 0) fail()
        return member
    }

    protected fun agentPath(id: String): String {
        if (!id.validComponent()) fail(INVALID_REQUEST)
        return "v1/agents/${transport.segment(id)}"
    }

    private fun sessionPath(id: String): String {
        if (!id.validComponent()) fail(INVALID_REQUEST)
        return "v1/sessions/${transport.segment(id)}"
    }

    override suspend fun primaryLastActivity(member: TeamMember, sessionId: String): Long? {
        checked(member)
        if (member.conversationSessionId != sessionId) fail(FORBIDDEN)
        val current = teamMember(member.id)
        if (current.teamId != member.teamId || current.conversationSessionId != sessionId ||
            current.providerKind != member.providerKind || current.enabled != member.enabled ||
            current.available != member.available) fail(FORBIDDEN)
        val row = try {
            transport.get(sessionPath(sessionId)).obj("session")
        } catch (error: TalosException) {
            // A primary may be reserved before its first turn creates any history.
            if (error.reason == INVALID_RESPONSE && error.code in setOf("sessionNotFound", "resourceNotFound")) return null
            throw error
        }
        if (row.required("id") != sessionId || row.required("nodeId") != node ||
            row.required("userId") != transport.userId || row.string("boundAgentId") != member.id ||
            row.required("sessionKind") != "primary" || row.required("providerKind") != member.providerKind ||
            (row["projectId"] != null && row["projectId"] != JsonNull)) fail(FORBIDDEN)
        return (row["lastActivity"] as? JsonPrimitive)?.longOrNull ?: fail()
    }

    override suspend fun sendAgentAdmission(member: TeamMember, text: String, requestId: String): Admission {
        checked(member)
        if (text.isBlank() || requestId.isBlank() || !member.enabled || !member.available) fail(INVALID_REQUEST)
        verifyPrimary(member, member.conversationSessionId ?: fail(FORBIDDEN))
        val receipt = transport.post("${agentPath(member.id)}/send", buildJsonObject {
            put("agentRef", wire.encodeToJsonElement(member.agentRef))
            put("clientRequestId", requestId)
            put("text", text)
        })
        val status = when (receipt.required("status")) {
            "pending" -> AdmissionStatus.PENDING
            "accepted" -> AdmissionStatus.ACCEPTED
            else -> fail()
        }
        val session = receipt.required("sessionId")
        if (!session.validComponent() || member.conversationSessionId?.let { it != session } == true) fail(FORBIDDEN)
        return Admission(receipt.required("turnId"), status, receipt.string("messageId")?.takeIf { it.isNotBlank() })
    }

    override suspend fun agentFiles(member: TeamMember, cursor: String?): AttachmentPage {
        if (cursor?.isBlank() == true) fail(INVALID_REQUEST)
        val id = member.conversationSessionId ?: fail(FORBIDDEN)
        if (!verifyPrimary(member, id)) fail(FORBIDDEN)
        val page = transport.get("v1/files", mapOf("cursor" to cursor, "limit" to "100",
            "scope" to "personal", "sessionId" to id))
        val files = (page["data"] as? JsonArray ?: fail()).mapNotNull {
            val row = it as? JsonObject ?: fail()
            if (row.obj("scope").required("type") == "project") null else row.asAttachment(null)
        }.distinctBy { it.id }
        val next = if (page["nextCursor"] == null || page["nextCursor"] == JsonNull) null else page.required("nextCursor")
        if (next != null && next == cursor) fail()
        return AttachmentPage(files, next)
    }

    override suspend fun agentWork(member: TeamMember): List<SessionSummary> {
        checked(member)
        val rows = mutableMapOf<String, SessionSummary>()
        val cursors = mutableSetOf<String>()
        var cursor: String? = null
        do {
            val page = transport.get("v1/sessions", mapOf("after" to cursor, "boundAgentId" to member.id,
                "kind" to "work", "limit" to "20", "nodeId" to node)).read<MemberWork>()
            for (row in page.sessions) {
                if (row.userId != transport.userId || row.nodeId != node || row.sessionKind != "work" ||
                    row.boundAgentId != member.id || !row.id.validComponent()) fail(FORBIDDEN)
                rows.putIfAbsent(row.id, SessionSummary(row.id, row.title, row.lastActivity, row.hasActiveTurn, row.providerKind))
            }
            cursor = page.nextCursor
            if (cursor != null && (cursor.isBlank() || !cursors.add(cursor))) fail()
        } while (cursor != null)
        return rows.values.toList()
    }

    // Work is private. Never request its transcript, timeline or session/get projection.
    override suspend fun workStatus(member: TeamMember, sessionId: String): Snapshot {
        if (agentWork(member).none { it.id == sessionId }) fail(FORBIDDEN)
        val turn = transport.get("${sessionPath(sessionId)}/active-turn").read<Current>().activeTurn
        val id = turn?.identity?.checked(sessionId)
        val waiting = turn != null && turn.state == "waitingForInput" && !turn.cancellationRequested
        val action = if (waiting && id != null) turn?.pendingInput?.let { pendingAction(sessionId, id, it) } else null
        return Snapshot(emptyList(), id, waiting, turn?.cancellationRequested == true, false, pendingAction = action)
    }

    override suspend fun delegations(sessionId: String, cancelId: String?): List<TeamDelegation> =
        delegationSnapshot(sessionId, cancelId).items

    override suspend fun delegationSnapshot(sessionId: String, cancelId: String?): TeamDelegations {
        if (cancelId?.isBlank() == true) fail(INVALID_REQUEST)
        val response = transport.post("${sessionPath(sessionId)}/activity", buildJsonObject {
            put("type", if (cancelId == null) "delegations" else "cancelDelegation")
            if (cancelId != null) put("id", cancelId)
        })
        if (response.required("type") != "delegations") fail()
        val snapshot = response.read<TeamDelegations>()
        snapshot.items.forEach {
            if (it.id.isBlank() || it.requestId.isBlank() || !it.agentId.validComponent()) fail()
        }
        return snapshot
    }

    override suspend fun exchange(sessionId: String, requestId: String): List<TeamMessage> {
        if (requestId.isBlank()) fail(INVALID_REQUEST)
        val response = transport.post("${sessionPath(sessionId)}/activity", buildJsonObject {
            put("type", "exchange")
            put("requestId", requestId)
        })
        if (response.required("type") != "exchange") fail()
        return response.read<Exchange>().items
    }
}

/** Text uses agent/send. Primary file turns retain the server-selected model and permission mode. */
suspend fun Gateway.sendAgentFiles(
    member: TeamMember, text: String, requestId: String, files: List<Attachment>,
): Admission {
    val session = member.conversationSessionId ?: fail(FORBIDDEN)
    if (!member.enabled || !member.available || files.isEmpty() || files.any { it.projectId != null }) fail(INVALID_REQUEST)
    verifyPrimary(member, session)
    val settings = providerSettings(session, member.providerKind, member.id)
    if (files.any { !settings.selected.accepts(it) }) {
        throw TalosException(INVALID_REQUEST, "unsupportedAttachment", attachmentCheckFailed = true)
    }
    return send(session, requestId, text, newSession = false, attachments = files)
}

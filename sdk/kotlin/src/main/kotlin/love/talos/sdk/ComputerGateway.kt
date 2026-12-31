package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import love.talos.sdk.generated.GatewayHttpBindings

@Serializable
internal class Rows(val sessions: List<Row>, val nextCursor: String? = null)

@Serializable
internal class Row(
    val id: String,
    val userId: String,
    val nodeId: String,
    val projectId: String? = null,
    val boundAgentId: String? = null,
    val sessionKind: String = "standard",
    val title: String,
    val lastActivity: Long,
    val hasActiveTurn: Boolean,
    val providerKind: String,
    val pinned: Boolean? = null,
)

internal class ComputerGateway(
    private val http: Transport,
    private val userId: String,
    private val nodeId: String,
) : GatewayClient, GatewayHttpBindings by GatewayHttpExecutor(http),
    AttachmentGateway by ComputerAttachments(http, userId),
    ModeGateway by ComputerModes(http), WorkerGateway by ComputerWorkers(http), QueueGateway by ComputerQueue(http),
    PreferencesGateway by ComputerPreferences(http), WorkspaceGateway by ComputerWorkspace(http),
    TeamGateway by ComputerTeams(http), ProviderGateway by ComputerProviders(http), GitGateway by ComputerGit(http),
    CommandsGateway by ComputerCommands(http), SessionManagement by ComputerSessions(http) {
    override suspend fun resolve(action: PendingAction, answer: Answer) = http.respond(action, answer)

    private val projects = Projects(http, nodeId)

    override suspend fun projects() = projects.list()
    override suspend fun directory(path: String?) = projects.directory(path)
    override suspend fun createProject(name: String, directory: String) = projects.create(name, directory)
    override suspend fun renameProject(projectId: String, name: String) = projects.rename(projectId, name)
    override suspend fun recent(cursor: String?) = sessions(cursor, ordinaryOnly = true)
    override suspend fun allRecent(cursor: String?) = sessions(cursor)
    override suspend fun projectSessions(projectId: String, cursor: String?): SessionPage {
        if (projectId.isBlank()) fail(INVALID_REQUEST)
        return sessions(cursor, projectId)
    }

    private suspend fun sessions(cursor: String?, projectId: String? = null, ordinaryOnly: Boolean = false): SessionPage {
        val query = mapOf("nodeId" to nodeId, "withoutProject" to if (ordinaryOnly) "true" else null,
            "projectId" to projectId, "limit" to "20", "after" to cursor)
        val page = http.get("v1/sessions", query).read<Rows>()
        val rows = page.sessions.mapNotNull {
            if (it.userId != userId || it.nodeId != nodeId) fail(FORBIDDEN)
            if (projectId != null && it.projectId != projectId) fail(FORBIDDEN)
            if (it.projectId?.isBlank() == true) fail()
            if (it.boundAgentId != null || it.sessionKind != "standard") return@mapNotNull null
            validateSession(it.id)
            SessionSummary(it.id, it.title, it.lastActivity, it.hasActiveTurn, it.providerKind,
                projectId = if (ordinaryOnly) null else it.projectId, pinned = it.pinned)
        }
        if (page.nextCursor != null && (page.nextCursor.isBlank() || page.nextCursor == cursor)) fail()
        return SessionPage(rows, page.nextCursor)
    }

    override suspend fun waitingForInput(sessionId: String): Boolean {
        validateSession(sessionId)
        val response = http.get("v1/sessions/${http.segment(sessionId)}/active-turn")
        if (response["activeTurn"] == JsonNull) return false
        val active = response.obj("activeTurn")
        active.obj("identity").read<Identity>().checked(sessionId)
        return active.required("state") == "waitingForInput" && active["cancellationRequested"] != JsonPrimitive(true)
    }

    override suspend fun turnPreview(sessionId: String): TurnPreview {
        validateSession(sessionId)
        val current = http.get("v1/sessions/${http.segment(sessionId)}/active-turn").read<Current>()
        val active = current.activeTurn ?: return TurnPreview.IDLE
        active.identity.checked(sessionId)
        return when {
            active.cancellationRequested || active.state == "cancelling" -> TurnPreview.CANCELLING
            active.state == "waitingForInput" || active.pendingInput?.string("type") == "userAction" -> TurnPreview.WAITING
            active.messages.any { row -> row.blocks.any { block ->
                block.type == "toolCall" && (block.status == "running" || block.status == "queued")
            } } -> TurnPreview.TOOL
            else -> TurnPreview.RUNNING
        }
    }

    override suspend fun snapshot(sessionId: String) = timeline(sessionId).load().snapshot()

    override suspend fun olderHistory(sessionId: String, cursor: String) = timeline(sessionId).older(cursor)

    override fun observe(sessionId: String) = timeline(sessionId).observe()

    override fun observePrimary(sessionId: String) = timeline(sessionId).observe(keepListening = true)

    private fun timeline(sessionId: String): Timeline {
        validateSession(sessionId)
        return Timeline(http, sessionId, "v1/sessions/${http.segment(sessionId)}")
    }

    private fun validateSession(sessionId: String) {
        if (sessionId.isBlank() || sessionId == "." || sessionId == "..") fail(INVALID_REQUEST)
    }

    override suspend fun send(sessionId: String, requestId: String, text: String, newSession: Boolean,
                              projectId: String?, attachments: List<Attachment>,
                              activation: ModeActivation?, options: ProviderOptions?, gitPlacement: GitPlacement?): Admission {
        validateSession(sessionId)
        if (text.isBlank() && attachments.isEmpty()) fail(INVALID_REQUEST)
        if (projectId?.isBlank() == true || attachments.distinctBy { it.id }.size != attachments.size) fail(INVALID_REQUEST)
        try {
            for (file in attachments) {
                if ((file.projectId != null && file.projectId != projectId) || attachment(file.id, projectId) != file) fail(FORBIDDEN)
            }
        } catch (e: TalosException) {
            throw TalosException(e.reason, e.code, attachmentCheckFailed = true)
        }
        val body = buildJsonObject {
            put("nodeId", nodeId)
            put("sessionId", sessionId)
            put("clientRequestId", requestId)
            putProviderOptions(newSession, options, attachments)
            if (newSession && projectId != null) {
                put("projectId", projectId)
                put("currentDirectory", JsonNull)
            }
            if (gitPlacement != null) addGitPlacement(gitPlacement, newSession, projectId)
            putJsonObject("input") {
                putJsonArray("content") {
                    if (activation != null) addMode(activation, nodeId) else if (text.isNotBlank()) addJsonObject {
                        put("type", "text")
                        put("text", text)
                    }
                    addAttachments(attachments)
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

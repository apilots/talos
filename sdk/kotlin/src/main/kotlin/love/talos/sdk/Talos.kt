package love.talos.sdk

import kotlinx.coroutines.flow.Flow
import java.io.IOException

interface Talos {
    suspend fun checkService()
    suspend fun startLogin(): LoginAttempt
    suspend fun pollLogin(loginId: String): LoginResult
    suspend fun cancelLogin(loginId: String)
    suspend fun verify(credential: Credential): Credential
    suspend fun computers(credential: Credential): List<Computer>
    suspend fun logout(credential: Credential)
    fun gateway(credential: Credential, nodeId: String): Gateway

    companion object {
        fun production(): Talos = Connections()
    }
}

class Credential(val userId: String, val username: String, val token: String)

class LoginAttempt(
    val loginId: String,
    val loginUrl: String,
    val userCode: String,
    val expiresAtMs: Long,
    val intervalMs: Long,
)

sealed interface LoginResult {
    data class Pending(val intervalMs: Long) : LoginResult
    data class Authenticated(val credential: Credential) : LoginResult
    data object Denied : LoginResult
    data object Expired : LoginResult
}

data class Computer(val nodeId: String, val displayName: String, val available: Boolean)

interface Gateway : ProjectGateway, AttachmentGateway {
    suspend fun resolve(action: PendingAction, answer: Answer)
    suspend fun recent(cursor: String? = null): SessionPage
    suspend fun snapshot(sessionId: String): Snapshot

    /** Starts with history and active state. Subsequent emissions replace the full snapshot. */
    fun observe(sessionId: String): Flow<Snapshot>
    suspend fun send(sessionId: String, requestId: String, text: String, newSession: Boolean,
                     projectId: String? = null, attachments: List<Attachment> = emptyList()): Admission
    suspend fun stop(sessionId: String, turnId: String): StopOutcome
}

data class SessionPage(val sessions: List<SessionSummary>, val nextCursor: String?)
data class SessionSummary(
    val id: String,
    val title: String,
    val lastActivity: Long,
    val hasActiveTurn: Boolean,
    val providerKind: String,
    val projectId: String? = null,
)

data class Snapshot(
    val messages: List<Message>,
    val activeTurnId: String?,
    val waitingForInput: Boolean,
    val cancelling: Boolean,
    val lastTurnFailed: Boolean,
    /** Terminal turns in the loaded history window, including those with no visible text. */
    val completedTurnIds: Set<String> = emptySet(),
    val interrupted: Boolean = false,
    val pendingAction: PendingAction? = null,
)

data class Message(
    val id: String,
    val turnId: String,
    val isUser: Boolean,
    val text: String,
    val attachments: List<Attachment> = emptyList(),
    val activity: TurnActivity? = null,
    val isNotice: Boolean = false,
    val reply: ReplyInfo? = null,
)
data class Admission(val turnId: String, val status: AdmissionStatus)
enum class AdmissionStatus { PENDING, ACCEPTED, FAILED, FAILED_NO_FIRST_EVENT }
enum class StopOutcome { CANCELLED, COMPLETED, CLEANUP_UNCONFIRMED }

class TalosException(
    val reason: Reason, val code: String? = null,
    /** Validation failed before the turn request could reach the server. */
    val attachmentCheckFailed: Boolean = false,
) : IOException(reason.name) {
    internal val cursorExpired get() = code == "eventCursorExpired"
    enum class Reason { UNAUTHORIZED, FORBIDDEN, NETWORK, UNAVAILABLE, INVALID_RESPONSE, INVALID_REQUEST }
}

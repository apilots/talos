package love.talos.sdk

import kotlinx.coroutines.flow.Flow
import love.talos.sdk.generated.CloudLoginClientKind
import love.talos.sdk.generated.CloudLoginStartRequest
import love.talos.sdk.generated.GatewayHttpBindings
import java.io.IOException
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import kotlinx.serialization.json.JsonObject
import love.talos.sdk.generated.TypedGateway
import love.talos.sdk.generated.GatewayPaths

interface Talos {
    suspend fun checkService()
    suspend fun startLogin(): LoginAttempt = startLogin(CloudLoginStartRequest(CloudLoginClientKind.web, "Talos Kotlin"))
    suspend fun startLogin(request: CloudLoginStartRequest): LoginAttempt = fail(TalosException.Reason.UNAVAILABLE)
    suspend fun pollLogin(loginId: String): LoginResult
    suspend fun cancelLogin(loginId: String)
    suspend fun verify(credential: Credential): Credential
    suspend fun computers(credential: Credential): List<Computer>
    suspend fun logout(credential: Credential)
    fun retainSession(credential: Credential?) {}
    fun gateway(credential: Credential, nodeId: String): Gateway

    companion object {
        fun production(): Talos = TalosClient.production()
        fun production(routes: ComputerRoutesConfig): Talos = TalosClient.production(routes)
    }
}

@kotlinx.serialization.Serializable
data class ConnectionDevice(
    val deviceKeyId: String,
    val current: Boolean,
    val createdAt: Long,
    val revokedAt: Long? = null,
)

interface TalosClient : Talos {
    suspend fun listDevices(credential: Credential): List<ConnectionDevice>
    suspend fun revokeDevice(credential: Credential, deviceKeyId: String)
    override suspend fun startLogin(request: CloudLoginStartRequest): LoginAttempt
    suspend fun health(): JsonObject
    suspend fun capabilities(): JsonObject
    suspend fun mcpOauthCallback(state: String, code: String? = null, error: String? = null,
                                 issuer: String? = null): String
    override fun gateway(credential: Credential, nodeId: String): GatewayClient
    fun forComputer(credential: Credential, nodeId: String): GatewayClient = gateway(credential, nodeId)
    fun withCredential(credential: Credential): BoundTalosClient = BoundTalosClient(this, credential)
    fun onNetworkChanged() {}

    companion object {
        fun production(): TalosClient = Connections()
        /** Supply platform signing, persistent key storage and local network eligibility. */
        fun forOrigin(origin: String, keys: DeviceKeyStore, lanAccess: LanAccessChecker? = null): TalosClient =
            Connections(gatewayOrigin(origin), deviceKeys = keys, lanAccess = lanAccess)
        fun production(keys: DeviceKeyStore, lanAccess: LanAccessChecker? = null): TalosClient =
            Connections(deviceKeys = keys, lanAccess = lanAccess)
        fun forOrigin(origin: String): TalosClient = Connections(gatewayOrigin(origin))

        /** Browser destination only. Does not issue a request or attach credentials. */
        fun mcpOauthCallbackUrl(origin: String, state: String, code: String? = null,
                                error: String? = null, issuer: String? = null): String =
            gatewayOrigin(origin).route(GatewayPaths.AUTH_MCP_OAUTH_CALLBACK,
                mcpCallbackQuery(state, code, error, issuer)).build().toString()

        private fun gatewayOrigin(origin: String): okhttp3.HttpUrl {
            val url = origin.toHttpUrlOrNull() ?: fail(TalosException.Reason.INVALID_REQUEST)
            url.requireGatewayOrigin()
            return url
        }
        fun forOrigin(origin: String, routes: ComputerRoutesConfig): TalosClient = Connections(gatewayOrigin(origin), routes)
        fun production(routes: ComputerRoutesConfig): TalosClient = Connections(routesConfig = routes)
    }
}

class BoundTalosClient internal constructor(
    private val client: TalosClient,
    private val credential: Credential,
) {
    suspend fun listDevices(): List<ConnectionDevice> = client.listDevices(credential)
    suspend fun revokeDevice(deviceKeyId: String) = client.revokeDevice(credential, deviceKeyId)
    suspend fun verify(): Credential = client.verify(credential)
    suspend fun computers(): List<Computer> = client.computers(credential)
    suspend fun logout() = client.logout(credential)
    fun forComputer(nodeId: String): GatewayClient = client.forComputer(credential, nodeId)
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

interface Gateway : ProjectGateway, AttachmentGateway, ModeGateway, WorkerGateway, QueueGateway,
    WorkspaceGateway, PreferencesGateway, TeamGateway, ProviderGateway, GitGateway, CommandsGateway, SessionManagement {
    suspend fun resolve(action: PendingAction, answer: Answer)
    suspend fun recent(cursor: String? = null): SessionPage
    suspend fun snapshot(sessionId: String): Snapshot
    suspend fun waitingForInput(sessionId: String): Boolean = snapshot(sessionId).waitingForInput
    suspend fun turnPreview(sessionId: String): TurnPreview =
        if (waitingForInput(sessionId)) TurnPreview.WAITING else TurnPreview.IDLE
    suspend fun olderHistory(sessionId: String, cursor: String): Snapshot =
        fail(TalosException.Reason.UNAVAILABLE)

    /** Starts with history and active state. Subsequent emissions replace the full snapshot. */
    fun observe(sessionId: String): Flow<Snapshot>
    /** A background return may arrive even when there is no active foreground turn. */
    fun observePrimary(sessionId: String): Flow<Snapshot> = observe(sessionId)
    suspend fun interruptRequest(sessionId: String, requestId: String): StopOutcome = stop(sessionId, requestId)
    suspend fun askSide(rootId: String, sideId: String?, requestId: String, text: String,
                        projectId: String? = null, attachments: List<Attachment> = emptyList(),
                        options: ProviderOptions? = null): SideTurn = fail(TalosException.Reason.UNAVAILABLE)
    suspend fun send(sessionId: String, requestId: String, text: String, newSession: Boolean,
                     projectId: String? = null, attachments: List<Attachment> = emptyList(),
                     activation: ModeActivation? = null, options: ProviderOptions? = null,
                     gitPlacement: GitPlacement? = null): Admission
    suspend fun stop(sessionId: String, turnId: String): StopOutcome
}

interface GatewayClient : Gateway, GatewayHttpBindings, RemoteGateway {
    /** New event IDs applied after the baseline, including each record applied during replay. */
    fun observeTimelineCursors(sessionId: String): Flow<String>
    val typed: TypedGateway get() = TypedGateway(this)
}

data class SessionPage(val sessions: List<SessionSummary>, val nextCursor: String?)
data class SessionSummary(
    val id: String,
    val title: String,
    val lastActivity: Long,
    val hasActiveTurn: Boolean,
    val providerKind: String,
    val projectId: String? = null,
    val pinned: Boolean? = null,
    val waitingForInput: Boolean = false,
)

data class TerminalTurn(val turnId: String, val outcome: Outcome)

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
    val historyGeneration: Long? = null,
    val olderCursor: String? = null,
    val teamReceipts: List<TeamReceipt> = emptyList(),
    val compacting: Boolean = false,
    val reconnecting: Boolean = false,
    val primaryCompletion: PrimaryCompletion? = null,
    val lastEventSeq: Long? = null,
    val pendingUserAction: Boolean = false,
    val lastEventId: String? = null,
    /** Latest known terminal turn, retained while a later turn is active. */
    val terminalTurn: TerminalTurn? = null,
) {
    /** Binary- and positional-compatible 16-argument constructor for pre-lastEventId callers. */
    constructor(
        messages: List<Message>,
        activeTurnId: String?,
        waitingForInput: Boolean,
        cancelling: Boolean,
        lastTurnFailed: Boolean,
        completedTurnIds: Set<String> = emptySet(),
        interrupted: Boolean = false,
        pendingAction: PendingAction? = null,
        historyGeneration: Long? = null,
        olderCursor: String? = null,
        teamReceipts: List<TeamReceipt> = emptyList(),
        compacting: Boolean = false,
        reconnecting: Boolean = false,
        primaryCompletion: PrimaryCompletion? = null,
        lastEventSeq: Long? = null,
        pendingUserAction: Boolean = false,
    ) : this(
        messages = messages,
        activeTurnId = activeTurnId,
        waitingForInput = waitingForInput,
        cancelling = cancelling,
        lastTurnFailed = lastTurnFailed,
        completedTurnIds = completedTurnIds,
        interrupted = interrupted,
        pendingAction = pendingAction,
        historyGeneration = historyGeneration,
        olderCursor = olderCursor,
        teamReceipts = teamReceipts,
        compacting = compacting,
        reconnecting = reconnecting,
        primaryCompletion = primaryCompletion,
        lastEventSeq = lastEventSeq,
        pendingUserAction = pendingUserAction,
        lastEventId = null,
    )
}

enum class TurnPreview { IDLE, RUNNING, TOOL, WAITING, CANCELLING }

data class PrimaryCompletion(
    val turnId: String,
    val occurredAt: Long,
    val failed: Boolean,
)

data class Steering(val messageId: String, val ended: Boolean)

data class Message(
    val id: String,
    val turnId: String,
    val isUser: Boolean,
    val text: String,
    val attachments: List<Attachment> = emptyList(),
    val activity: TurnActivity? = null,
    val isNotice: Boolean = false,
    val steering: Steering? = null,
    val reply: ReplyInfo? = null,
    val isSubagentReport: Boolean = false,
    /** True only for a single plain input, with no additional mode or file blocks. */
    val isPlainTextInput: Boolean = isUser && text.isNotBlank() && attachments.isEmpty() && steering == null,
) {
    companion object {
        /** The timeline key for the first visible row of a wire message. */
        fun projectedId(turnId: String, messageId: String) = "${turnId.length}:$turnId:$messageId"
    }
}
data class SideTurn(val sessionId: String, val turnId: String)
data class Admission(val turnId: String, val status: AdmissionStatus, val messageId: String? = null)
enum class AdmissionStatus { PENDING, ACCEPTED, FAILED, FAILED_NO_FIRST_EVENT }
enum class StopOutcome { CANCELLED, COMPLETED, CLEANUP_UNCONFIRMED }

open class TalosException(
    val reason: Reason, val code: String? = null,
    /** Validation failed before the turn request could reach the server. */
    val attachmentCheckFailed: Boolean = false,
    message: String = reason.name,
) : IOException(message) {
    internal val cursorExpired get() = code == "eventCursorExpired"
    enum class Reason { UNAUTHORIZED, FORBIDDEN, NETWORK, UNAVAILABLE, INVALID_RESPONSE, INVALID_REQUEST }
}

package love.talos.android

import java.util.UUID
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import love.talos.sdk.*
import love.talos.storage.Draft
import love.talos.storage.Vault

internal enum class Problem { READ, ACCESS, SEND, UNCONFIRMED, STOP, STORAGE }

internal data class Chat(
    val sessionId: String?,
    val snapshot: Snapshot? = null,
    val draft: String = "",
    val loading: Boolean = true,
    val sending: Boolean = false,
    val stopping: Boolean = false,
    val pending: String? = null,
    val problem: Problem? = null,
    val files: List<Attachment> = emptyList(),
    val submitting: Boolean = false,
    val unconfirmedAction: PendingAction? = null,
)

/** Never infer acceptance from matching text or start another Turn after an ambiguous write. */
internal class Conversation(
    private val parent: CoroutineScope,
    private val gateway: Gateway,
    private val vault: Vault,
    private val user: String,
    private val computer: String,
    val row: SessionSummary?,
    val project: SessionProject? = null,
    private val expired: () -> Unit,
) {
    private val scope = CoroutineScope(parent.coroutineContext + SupervisorJob(parent.coroutineContext.job))
    private val state = MutableStateFlow(Chat(row?.id))
    val chat = state.asStateFlow()
    private var stream: Job? = null
    private var draftJob: Job? = null
    private var pending: Draft? = null
    private var pendingSource = row?.id
    private var visible = true
    private var restored = false
    private val projectId = row?.projectId ?: project?.id
    private fun draftKey(id: String?) = id ?: projectId?.let { "project-draft:$it" }
    private var uploading = false
    fun uploadBusy(value: Boolean) { uploading = value }

    private var deciding = false
    private var acknowledged: PendingAction? = null

    suspend fun upload(filename: String, data: ByteArray): Attachment {
        scope.ensureActive()
        val file = gateway.uploadAttachment(filename, data, projectId)
        scope.ensureActive()
        return file
    }

    suspend fun computerFiles(cursor: String?) = gateway.computerFiles(projectId, cursor)
    suspend fun sessionFiles(category: SessionFileCategory, cursor: String?) =
        gateway.sessionFiles(category, requireNotNull(state.value.sessionId), projectId, cursor)

    suspend fun resolveFile(id: String) = gateway.attachment(id, projectId)
    suspend fun download(file: Attachment) = gateway.loadAttachment(file, projectId)

    fun attach(file: Attachment) {
        if (file.projectId == null || file.projectId == projectId) updateFiles((state.value.files + file).distinctBy { it.id })
    }

    fun remove(file: Attachment) = updateFiles(state.value.files - file)

    private fun updateFiles(files: List<Attachment>) {
        if (!scope.isActive || !restored || pending != null || state.value.sending) return
        draftJob?.cancel()
        state.update { it.copy(files = files, problem = it.problem.takeUnless { p -> p == Problem.SEND }) }
        write(state.value.sessionId, Draft(state.value.draft, files = files))
    }

    init { restore() }

    private fun restore() = scope.launch {
        try {
            val draft = vault.read(user, computer, draftKey(row?.id))
            restored = true
            if (draft.requestId != null && draft.sessionId != null) {
                pending = draft
                state.update { it.copy(pending = draft.text, loading = false,
                    problem = if (draft.acceptedTurn == null) Problem.UNCONFIRMED else null,
                    sessionId = if (draft.acceptedTurn != null) draft.sessionId else row?.id) }
                if (draft.acceptedTurn != null) observe()
            } else {
                state.update { it.copy(draft = draft.text, files = draft.files, loading = row != null, problem = null) }
                observe()
            }
        } catch (e: Exception) {
            ensureActive()
            state.update { it.copy(loading = false, problem = Problem.STORAGE) }
        }
    }

    private fun write(id: String?, draft: Draft) = parent.launch {
        try {
            vault.write(user, computer, draftKey(id), draft)
        } catch (e: Exception) {
            ensureActive()
            state.update { it.copy(problem = Problem.STORAGE) }
        }
    }

    fun edit(value: String) {
        val now = state.value
        if (!restored || pending != null || now.sending) return
        state.update { it.copy(draft = value, problem = it.problem.takeUnless { p -> p == Problem.SEND }) }
        draftJob?.cancel()
        draftJob = scope.launch {
            delay(220)
            write(now.sessionId, Draft(value, files = now.files))
        }
    }

    private fun flush() {
        if (draftJob?.isActive == true && pending == null) {
            draftJob?.cancel()
            write(state.value.sessionId, Draft(state.value.draft, files = state.value.files))
        }
    }

    fun visible(active: Boolean) {
        visible = active
        if (!active) {
            stream?.cancel()
            state.update { it.copy(loading = true) }
            flush()
        } else if (restored) {
            if (state.value.sessionId == null || state.value.problem in setOf(Problem.UNCONFIRMED, Problem.STORAGE)) {
                state.update { it.copy(loading = false) }
            } else if (!state.value.sending && !state.value.stopping && !deciding) observe()
        }
    }

    fun close() {
        flush()
        scope.cancel()
    }

    fun send() {
        val now = state.value
        if (!visible || !restored || uploading || pending != null || now.sending || now.stopping || now.loading ||
            now.snapshot?.activeTurnId != null || (now.draft.isBlank() && now.files.isEmpty()) || now.problem != null) return
        draftJob?.cancel()
        val request = Draft(now.draft, UUID.randomUUID().toString(), now.sessionId ?: UUID.randomUUID().toString(), files = now.files)
        submit(request)
    }

    private fun submit(request: Draft) {
        val id = requireNotNull(request.sessionId)
        val requestId = requireNotNull(request.requestId)
        val source = state.value.sessionId
        val retrying = pending != null
        pendingSource = source
        stream?.cancel()
        pending = request
        state.update { it.copy(sending = true, pending = request.text, draft = "", files = emptyList(), problem = null) }
        scope.launch {
            try {
                vault.write(user, computer, draftKey(source), request)
                ensureActive()
                val admission = gateway.send(id, requestId, request.text, source == null, projectId, request.files)
                ensureActive()
                if (admission.status in setOf(AdmissionStatus.FAILED, AdmissionStatus.FAILED_NO_FIRST_EVENT)) {
                    rejected(source, request, Problem.SEND)
                    return@launch
                }
                val confirmed = Draft(request.text, requestId, id, admission.turnId, request.files)
                // An accepted receipt binds the destination even before the history catches up.
                vault.write(user, computer, draftKey(source), if (admission.status == AdmissionStatus.ACCEPTED) Draft() else confirmed)
                pending = confirmed
                state.update { it.copy(sessionId = id, sending = false) }
                observe()
            } catch (e: TalosException) {
                ensureActive()
                if (e.attachmentCheckFailed && e.reason != TalosException.Reason.UNAUTHORIZED) {
                    if (retrying) state.update { it.copy(sending = false, problem = Problem.UNCONFIRMED) }
                    else rejected(source, request, Problem.SEND)
                    return@launch
                }
                if (e.code == "activeTurnRunning") {
                    rejected(source, request, Problem.READ)
                    observe()
                    return@launch
                }
                when (e.reason) {
                    TalosException.Reason.UNAUTHORIZED -> expired()
                    TalosException.Reason.FORBIDDEN -> rejected(source, request, Problem.ACCESS)
                    TalosException.Reason.INVALID_REQUEST -> rejected(source, request, Problem.SEND)
                    else -> state.update { it.copy(sending = false, problem = Problem.UNCONFIRMED) }
                }
            } catch (e: Exception) {
                ensureActive()
                state.update { it.copy(sending = false, problem = Problem.STORAGE) }
            }
        }
    }

    private fun rejected(source: String?, request: Draft, problem: Problem) {
        pending = null
        state.update { it.copy(sending = false, draft = request.text, files = request.files, pending = null, problem = problem) }
        write(source, Draft(request.text, files = request.files))
    }

    fun retry() {
        if (state.value.sending || state.value.stopping || state.value.loading) return
        when (state.value.problem) {
            Problem.UNCONFIRMED -> pending?.let(::submit)
            Problem.STORAGE -> when {
                !restored -> restore()
                pending != null -> pending?.let { if (it.acceptedTurn == null) submit(it) else observe() }
                else -> { state.update { it.copy(problem = null) }; write(state.value.sessionId, Draft(state.value.draft, files = state.value.files)) }
            }
            Problem.SEND -> state.update { it.copy(problem = null) }
            else -> observe()
        }
    }

    private fun observe() {
        val id = state.value.sessionId ?: return
        if (!visible) return
        stream?.cancel()
        stream = scope.launch {
            state.update { it.copy(loading = pending == null, problem = null) }
            try {
                // Admission can precede the first projected event. Only a matching turn resolves the draft.
                repeat(5) { attempt ->
                    gateway.observe(id).collect { snapshot ->
                        ensureActive()
                        val expected = pending?.acceptedTurn
                        if (expected != null && (snapshot.activeTurnId == expected || expected in snapshot.completedTurnIds ||
                            snapshot.messages.any { it.turnId == expected })) {
                            vault.write(user, computer, draftKey(pendingSource), Draft())
                            pending = null
                        }
                        if (snapshot.pendingAction != acknowledged) acknowledged = null
                        state.update { it.copy(snapshot = snapshot, loading = false, pending = pending?.text,
                            submitting = acknowledged != null,
                            unconfirmedAction = it.unconfirmedAction?.takeIf { action -> action == snapshot.pendingAction }) }
                    }
                    if (pending == null) return@launch
                    delay(400L * (attempt + 1))
                }
                state.update { it.copy(problem = Problem.READ, loading = false) }
            } catch (e: Exception) {
                ensureActive()
                handle(e, Problem.READ)
            }
        }
    }

    fun respond(action: PendingAction, answer: Answer) {
        val now = state.value
        if (!visible || now.submitting || now.loading || now.problem != null || now.snapshot?.pendingAction != action ||
            action.sessionId != now.sessionId || !action.allows(answer)) return
        stream?.cancel()
        deciding = true
        state.update { it.copy(submitting = true, unconfirmedAction = null) }
        scope.launch {
            try {
                gateway.resolve(action, answer)
                ensureActive()
                acknowledged = action
            } catch (error: TalosException) {
                ensureActive()
                if (error.reason == TalosException.Reason.UNAUTHORIZED) return@launch expired()
                state.update { it.copy(unconfirmedAction = action) }
            } finally {
                deciding = false
            }
            // Always re-read the authoritative action. A lost receipt must never replay the decision.
            observe()
        }
    }

    fun stop() {
        val now = state.value
        val turn = now.snapshot?.activeTurnId ?: return
        val id = now.sessionId ?: return
        if (!visible || now.loading || now.stopping || now.sending || now.snapshot.cancelling || now.snapshot.waitingForInput) return
        stream?.cancel()
        state.update { it.copy(stopping = true) }
        scope.launch {
            try {
                val outcome = gateway.stop(id, turn)
                ensureActive()
                state.update { it.copy(stopping = false) }
                if (outcome == StopOutcome.CLEANUP_UNCONFIRMED) state.update { it.copy(problem = Problem.STOP) }
                else observe()
            } catch (e: Exception) {
                ensureActive()
                handle(e, Problem.STOP)
            }
        }
    }

    private fun handle(e: Exception, fallback: Problem) {
        val issue = when ((e as? TalosException)?.reason) {
            TalosException.Reason.UNAUTHORIZED -> return expired()
            TalosException.Reason.FORBIDDEN -> Problem.ACCESS
            null -> Problem.STORAGE
            else -> fallback
        }
        state.update { it.copy(loading = false, stopping = false, problem = issue) }
    }
}

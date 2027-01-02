package love.talos.android

import java.util.UUID
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import love.talos.sdk.*
import love.talos.sessions.sideQuestion
import love.talos.storage.Draft
import love.talos.storage.Vault

internal enum class Problem { READ, ACCESS, SEND, UNCONFIRMED, STOP, STORAGE }

internal data class Chat(
    val sessionId: String?,
    val snapshot: Snapshot? = null,
    val draft: String = "",
    val loading: Boolean = true,
    val loadingOlder: Boolean = false,
    val olderFailed: Boolean = false,
    val sending: Boolean = false,
    val stopping: Boolean = false,
    val pending: String? = null,
    val problem: Problem? = null,
    val files: List<Attachment> = emptyList(),
    val mode: Mode? = null,
    val options: ProviderOptions? = null,
    val confirmPermission: String? = null,
    val gitPlacement: GitPlacement? = null,
    val revision: Int = 0,
    val submitting: Boolean = false,
    val unconfirmedAction: PendingAction? = null,
    val withdrawing: Set<String> = emptySet(),
    val withdrawalFeedback: WithdrawalFeedback? = null,
)

internal class WithdrawalFeedback(val outcome: WithdrawalOutcome?)

internal fun conversationKey(projectId: String?, id: String?): String? = when {
    projectId != null && id != null -> "/project/${projectId.length}:$projectId/$id"
    projectId != null -> "project-draft:$projectId"
    id != null -> "/session/$id"
    else -> null
}

/** Never infer acceptance from matching text or start another Turn after an ambiguous write. */
internal class Conversation(
    private val parent: CoroutineScope,
    val gateway: Gateway,
    private val vault: Vault,
    private val user: String,
    private val computer: String,
    val row: SessionSummary?,
    val project: SessionProject? = null,
    private val draftScope: CoroutineScope = parent,
    private val initialMode: Mode? = null,
    val side: SideParent? = null,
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
    private var sideOpen = false
    private var restored = false
    private var unconfirmedPermission: String? = null
    val projectId = row?.projectId ?: project?.id ?: side?.projectId
    private fun draftKey(id: String?) = side?.key(id) ?: conversationKey(projectId, id)

    fun child(root: String, generation: Long?, saved: SideChat?): Conversation? {
        val now = state.value
        if (side != null || !visible || root != now.sessionId || now.snapshot == null ||
            now.snapshot.historyGeneration != generation || now.loading || now.sending || now.pending != null) return null
        val summary = saved?.let { SessionSummary(it.id, it.title, it.statusAt, it.status.active, "kernel", projectId) }
        return Conversation(scope, gateway, vault, user, computer, summary, project, draftScope,
            side = SideParent(root, generation, projectId), expired = expired)
    }

    fun startSide(question: String, consume: () -> Unit) {
        check(side != null && row == null)
        scope.launch {
            val draft = chat.first { !it.loading }
            if (draft.problem == Problem.STORAGE) return@launch
            if (question.isEmpty()) {
                consume()
            } else if (draft.pending == null && draft.draft.isEmpty() && draft.files.isEmpty() && draft.sessionId == null) {
                edit(question)
                flush()
                consume()
                send()
            }
        }
    }

    fun consumeCommand(expected: String) {
        if (state.value.draft != expected) return
        edit("")
        flush()
    }

    fun appendAnswer(answer: String): Boolean {
        if (!visible) return false
        val text = state.value.withAnswer(answer) ?: return false
        edit(text)
        flush()
        return true
    }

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
        write(state.value.sessionId, state.value.unsent())
    }

    init { restore() }

    private fun restore() = scope.launch {
        try {
            val draft = vault.read(user, computer, draftKey(row?.id))
            ensureActive()
            require(draft.files.all { it.projectId == null || it.projectId == projectId })
            require(row == null || draft.sessionId == null || draft.sessionId == row.id)
            restored = true
            if (draft.requestId != null && draft.sessionId != null) {
                pending = draft
                unconfirmedPermission = draft.options.elevatedPermission()
                state.update { it.copy(pending = draft.text, options = draft.options, confirmPermission = null, gitPlacement = draft.gitPlacement, loading = false,
                    problem = if (draft.acceptedTurn == null) Problem.UNCONFIRMED else null,
                    sessionId = if (draft.acceptedTurn != null) draft.sessionId else row?.id) }
                if (draft.acceptedTurn != null) observe()
            } else {
                val options = draft.options.persisted(row?.id)
                unconfirmedPermission = options.elevatedPermission()
                state.update { it.copy(draft = draft.text, files = draft.files, mode = initialMode ?: draft.mode,
                    options = options, confirmPermission = null,
                    gitPlacement = draft.gitPlacement, loading = row != null, problem = null) }
                observe()
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            ensureActive()
            state.update { it.copy(loading = false, problem = Problem.STORAGE) }
        }
    }

    // Enqueue before navigation can cancel this chat or reopen its draft.
    private fun write(id: String?, draft: Draft) = draftScope.launch(start = CoroutineStart.UNDISPATCHED) {
        ensureActive()
        try {
            vault.write(user, computer, draftKey(id), draft)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            ensureActive()
            state.update { it.copy(problem = Problem.STORAGE) }
        }
    }

    fun edit(value: String) {
        val now = state.value
        if (!scope.isActive || !restored || pending != null || now.sending) return
        state.update { it.copy(draft = value, problem = it.problem.takeUnless { p -> p == Problem.SEND }) }
        draftJob?.cancel()
        draftJob = scope.launch {
            delay(220)
            write(now.sessionId, now.copy(draft = value).unsent())
        }
    }

    private fun flush() {
        if (draftJob?.isActive == true && pending == null) {
            draftJob?.cancel()
            write(state.value.sessionId, state.value.unsent())
        }
    }

    fun setSideVisible(open: Boolean) {
        if (sideOpen == open) return
        sideOpen = open
        if (pending == null && !state.value.sending && !state.value.stopping && !deciding) {
            observe(refresh = true, preserveError = true)
        }
    }

    fun visible(active: Boolean) {
        visible = active
        if (!active) {
            stream?.cancel()
            state.update { it.copy(loading = !it.sending && !it.stopping, confirmPermission = null) }
            flush()
        } else if (restored) {
            if (state.value.sessionId == null || state.value.problem in setOf(Problem.UNCONFIRMED, Problem.STORAGE)) {
                state.update { it.copy(loading = false) }
            } else if (!state.value.sending && !state.value.stopping && !deciding) observe()
        }
    }

    fun deleted() {
        if (!scope.isActive) return
        draftJob?.cancel()
        val root = state.value.sessionId ?: return
        val key = draftKey(root) ?: return
        val prefix = SideParent(root, null, projectId).prefix
        draftScope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                vault.removeSession(user, computer, key, prefix)
            } catch (_: Exception) {
                ensureActive()
                state.update { it.copy(problem = Problem.STORAGE) }
            }
        }
    }

    fun close() {
        if (!scope.isActive) return
        visible = false
        flush()
        scope.cancel()
    }

    private fun ProviderOptions?.elevatedPermission() =
        if (side != null) this?.permission?.takeIf { it != "askForApproval" } else null

    private fun ProviderOptions?.persisted(sessionId: String?): ProviderOptions? {
        val options = this ?: return null
        return when {
            side != null -> options.takeIf { it.provider == "kernel" }
                ?.takeUnless { it.model == null && it.effort == null && it.permission == null }
            sessionId == null -> options.copy(permission = null)
            else -> null
        }
    }

    private fun Chat.unsent() = Draft(draft, files = files, mode = mode,
        options = options.persisted(sessionId), gitPlacement = gitPlacement)

    fun changeOptions(value: ProviderOptions) {
        if (!scope.isActive || !restored || pending != null || state.value.sending) return
        val now = state.value
        if ((now.sessionId != null || side != null) && value.provider != (row?.providerKind ?: now.options?.provider ?: "kernel")) return
        if (unconfirmedPermission != null && value.permission != unconfirmedPermission) {
            unconfirmedPermission = if (unconfirmedPermission == "fullAccess" && value.permission == "approveForMe") value.permission else null
        }
        state.update { it.copy(options = value, confirmPermission = it.confirmPermission?.takeIf { mode -> mode == value.permission && mode == unconfirmedPermission }) }
        updateFiles(state.value.files)
    }

    fun confirmPermission(mode: String) {
        val now = state.value
        if (!scope.isActive || !visible || !restored || pending != null || now.sending || now.stopping || now.loading ||
            now.confirmPermission != mode || now.options?.permission != mode || unconfirmedPermission != mode) return
        unconfirmedPermission = null
        state.update { it.copy(confirmPermission = null) }
        send()
    }

    fun dismissPermissionConfirmation() {
        state.update { it.copy(confirmPermission = null) }
    }

    fun changePlacement(value: GitPlacement?) {
        if (!scope.isActive || !restored || pending != null || state.value.sending || state.value.sessionId != null) return
        state.update { it.copy(gitPlacement = value) }
        updateFiles(state.value.files)
    }

    fun changeMode(mode: Mode?) {
        if (!scope.isActive || !restored || pending != null || state.value.sending) return
        state.update { it.copy(mode = mode) }
        updateFiles(state.value.files)
    }

    fun send() = send(null)

    fun send(route: FollowUpRoute?) {
        val now = state.value
        // A dismissed suggestion, reconnect or stale callback must never route a private question upstream.
        if (sideQuestion(now.draft) != null) return
        if (!visible || !restored || uploading || pending != null || now.sending || now.stopping || now.loading ||
            (now.snapshot?.activeTurnId != null) != (route != null) || now.snapshot?.cancelling == true ||
            now.snapshot?.compacting == true || (route == FollowUpRoute.STEER && now.snapshot?.waitingForInput == true) ||
            (now.draft.isBlank() && (now.files.isEmpty() || now.mode != null)) || now.problem != null) return
        if (side != null && route == null && now.options?.permission != null && now.options.permission == unconfirmedPermission) {
            state.update { it.copy(confirmPermission = now.options.permission) }
            return
        }
        flush()
        val draft = Draft(now.draft, UUID.randomUUID().toString(), now.sessionId ?: UUID.randomUUID().toString(),
            files = now.files, mode = now.mode, activeTurn = now.snapshot?.activeTurnId, route = route,
            options = now.options.takeIf { now.sessionId == null || side != null }, gitPlacement = now.gitPlacement)
        if (side != null || now.mode == null && !now.draft.trimStart().startsWith("/")) return submit(draft)
        state.update { it.copy(sending = true) }
        scope.launch {
            try {
                val command = gateway.resolveMode(now.draft, now.mode)
                ensureActive()
                if (command is ModeSubmission.Message) {
                    val mode = command.activation?.mode
                    if (mode != null && now.sessionId != null && !gateway.modes(now.sessionId).canStart(mode)) {
                        state.update { it.copy(sending = false, problem = Problem.SEND) }
                        return@launch
                    }
                    submit(draft.copy(activation = command.activation))
                } else {
                    if (now.sessionId == null || now.files.isNotEmpty()) {
                        state.update { it.copy(sending = false, problem = Problem.SEND) }
                        return@launch
                    }
                    gateway.cancelMode(now.sessionId, command)
                    ensureActive()
                    state.update { it.copy(sending = false, draft = "", mode = null, revision = it.revision + 1) }
                    write(now.sessionId, Draft())
                }
            } catch (e: CancellationException) {
                throw e
            } catch (error: Exception) {
                ensureActive()
                val reason = (error as? TalosException)?.reason
                if (reason == TalosException.Reason.UNAUTHORIZED) {
                    state.update { it.copy(sending = false) }
                    expired()
                } else {
                    val problem = if (reason == TalosException.Reason.FORBIDDEN) Problem.ACCESS else Problem.SEND
                    state.update { it.copy(sending = false, problem = problem) }
                }
            }
        }
    }

    private fun submit(request: Draft) {
        val id = requireNotNull(request.sessionId)
        val requestId = requireNotNull(request.requestId)
        val source = state.value.sessionId
        val retrying = pending != null
        pendingSource = source
        stream?.cancel()
        pending = request
        state.update { it.copy(sending = true, pending = request.text, draft = "", mode = null, files = emptyList(), problem = null) }
        scope.launch {
            try {
                vault.write(user, computer, draftKey(source), request)
                ensureActive()
                if (request.route != null) {
                    gateway.followUp(id, requireNotNull(request.activeTurn), requestId, request.text,
                        requireNotNull(request.route), projectId, request.files, request.activation, replay = retrying)
                    ensureActive()
                    pending = null
                    state.update { it.copy(pending = null, revision = it.revision + 1) }
                    vault.write(user, computer, draftKey(source), if (side != null) Draft(options = state.value.options.persisted(source)) else Draft())
                    ensureActive()
                    state.update { it.copy(sending = false) }
                    observe()
                    return@launch
                }
                val child = side?.let {
                    gateway.askSide(it.root, source, requestId, request.text, projectId, request.files, request.options)
                }
                val admission = if (child != null) Admission(child.turnId, AdmissionStatus.ACCEPTED)
                else gateway.send(id, requestId, request.text, source == null,
                    projectId, request.files, request.activation, request.options, request.gitPlacement)
                ensureActive()
                if (admission.status in setOf(AdmissionStatus.FAILED, AdmissionStatus.FAILED_NO_FIRST_EVENT)) {
                    rejected(source, request, Problem.SEND)
                    return@launch
                }
                val confirmed = request.copy(acceptedTurn = admission.turnId)
                // An accepted receipt binds the destination even before the history catches up.
                pending = confirmed
                if (child != null) unconfirmedPermission = null
                state.update { it.copy(sessionId = child?.sessionId ?: id, gitPlacement = null,
                    options = if (child != null) null else it.options, revision = it.revision + 1) }
                vault.write(user, computer, draftKey(source), if (admission.status == AdmissionStatus.ACCEPTED) Draft() else confirmed)
                ensureActive()
                state.update { it.copy(sending = false) }
                observe()
            } catch (e: TalosException) {
                ensureActive()
                if (e.attachmentCheckFailed && e.reason != TalosException.Reason.UNAUTHORIZED) {
                    if (retrying) state.update { it.copy(sending = false, problem = Problem.UNCONFIRMED) }
                    else rejected(source, request, Problem.SEND)
                    return@launch
                }
                if (request.route == FollowUpRoute.STEER && e.code in setOf("resourceNotFound", "conflict")) {
                    rejected(source, request, Problem.SEND)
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
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                ensureActive()
                state.update { it.copy(sending = false, problem = Problem.STORAGE) }
            }
        }
    }

    private fun rejected(source: String?, request: Draft, problem: Problem) {
        pending = null
        state.update { it.copy(sending = false, draft = request.text, files = request.files, mode = request.mode, pending = null, problem = problem) }
        write(source, state.value.unsent())
        if (request.route != null && problem == Problem.SEND) observe(refresh = true, preserveError = true)
    }

    // Queue/add has no idempotency key. On an ambiguous receipt expose the draft
    // for review alongside the refreshed queue, never repeat the write on retry.
    private fun recoverUnconfirmed(request: Draft) {
        if (request.route == FollowUpRoute.QUEUE) {
            rejected(pendingSource, request, Problem.READ)
            observe()
        } else if (request.acceptedTurn == null) submit(request) else observe()
    }

    fun retry() {
        if (!visible || state.value.sending || state.value.stopping || state.value.loading) return
        when (state.value.problem) {
            Problem.UNCONFIRMED -> pending?.let(::recoverUnconfirmed)
            Problem.STORAGE -> when {
                !restored -> restore()
                pending != null -> pending?.let(::recoverUnconfirmed)
                else -> {
                    state.update { it.copy(loading = true) }
                    scope.launch {
                        try {
                            val now = state.value
                            vault.write(user, computer, draftKey(now.sessionId), now.unsent())
                            ensureActive()
                            state.update { it.copy(loading = false, problem = null) }
                            observe()
                        } catch (e: CancellationException) {
                            throw e
                        } catch (_: Exception) {
                            ensureActive()
                            state.update { it.copy(loading = false, problem = Problem.STORAGE) }
                        }
                    }
                }
            }
            Problem.SEND -> state.update { it.copy(problem = null) }
            else -> observe()
        }
    }

    fun older() {
        val chat = state.value
        val id = chat.sessionId ?: return
        val cursor = chat.snapshot?.olderCursor ?: return
        if (chat.loadingOlder || chat.loading || !visible) return
        state.update { it.copy(loadingOlder = true, olderFailed = false) }
        scope.launch {
            try {
                val page = gateway.olderHistory(id, cursor)
                ensureActive()
                val current = state.value.snapshot?.prependingHistory(page, cursor)
                state.update { it.copy(snapshot = current ?: it.snapshot, loadingOlder = false) }
                if (current == null && !state.value.sending && state.value.problem == null) observe()
            } catch (e: TalosException) {
                ensureActive()
                state.update { it.copy(loadingOlder = false, olderFailed = true) }
                if (e.reason == TalosException.Reason.UNAUTHORIZED) expired()
            }
        }
    }

    private val withdrawalKeys = mutableMapOf<String, String>()

    fun withdraw(message: Message) {
        val now = state.value
        val session = now.sessionId ?: return
        val snapshot = now.snapshot ?: return
        val target = message.steering ?: return
        if (!scope.isActive || !visible || target.ended || message.id in now.withdrawing ||
            snapshot.activeTurnId != message.turnId || message !in snapshot.messages) return
        val request = withdrawalKeys.getOrPut(message.id) { UUID.randomUUID().toString() }
        state.update { it.copy(withdrawing = it.withdrawing + message.id) }
        scope.launch {
            val outcome = try {
                gateway.withdrawInput(session, message.turnId, target.messageId, request).outcome
            } catch (error: TalosException) {
                ensureActive()
                if (error.reason == TalosException.Reason.UNAUTHORIZED) expired()
                null
            }
            ensureActive()
            val feedback = WithdrawalFeedback(outcome)
            state.update { it.copy(withdrawing = it.withdrawing - message.id, withdrawalFeedback = feedback) }
            // A lost receipt also requires reconciliation. Never retry a send or overwrite a newer draft.
            val current = state.value
            if (!current.sending && !current.stopping && !deciding && pending == null &&
                current.problem == null && current.snapshot?.messages?.contains(message) == true) observe(refresh = true)
            delay(3500)
            state.update { if (it.withdrawalFeedback === feedback) it.copy(withdrawalFeedback = null) else it }
        }
    }

    fun refreshSide(previous: SideChat?, current: SideChat?) {
        val now = state.value
        if (side == null || current == null || current.id != now.sessionId || !visible ||
            now.snapshot == null || now.snapshot.activeTurnId != null || now.problem != null ||
            now.loading || now.sending || now.stopping || now.submitting || pending != null) return
        if (previous?.status != current.status || previous.statusAt != current.statusAt) observe(refresh = true)
    }

    private fun observe(refresh: Boolean = false, preserveError: Boolean = false) {
        val id = state.value.sessionId ?: return
        if (!visible) return
        stream?.cancel()
        stream = scope.launch {
            state.update { it.copy(loading = !refresh && pending == null, problem = it.problem.takeIf { preserveError }) }
            try {
                // Admission can precede the first projected event. Only a matching turn resolves the draft.
                var attempts = 0
                while (attempts < 5) {
                    val continuous = sideOpen && pending == null
                    val timeline = if (continuous) gateway.observePrimary(id) else gateway.observe(id)
                    timeline.collect { snapshot ->
                        ensureActive()
                        if (withdrawalKeys.isNotEmpty()) {
                            withdrawalKeys.keys.retainAll(snapshot.messages.filter { it.steering?.ended == false }.map { it.id }.toSet())
                        }
                        val expected = pending?.acceptedTurn
                        if (expected != null && (expected in snapshot.completedTurnIds ||
                            (side != null && snapshot.activeTurnId == expected) ||
                            snapshot.messages.any { message ->
                                message.turnId == expected && message.isUser && message.steering == null &&
                                    (message.text.isNotBlank() || message.attachments.isNotEmpty())
                            })) {
                            vault.write(user, computer, draftKey(pendingSource), Draft())
                            pending = null
                        }
                        if (snapshot.pendingAction != acknowledged) acknowledged = null
                        state.update { it.copy(snapshot = snapshot.preservingHistory(it.snapshot), loading = false, pending = pending?.text,
                            submitting = acknowledged != null,
                            unconfirmedAction = it.unconfirmedAction?.takeIf { action -> action == snapshot.pendingAction }) }
                    }
                    if (pending == null) {
                        if (sideOpen && !continuous) continue
                        return@launch
                    }
                    attempts++
                    delay(400L * attempts)
                }
                state.update { it.copy(problem = Problem.READ, loading = false) }
            } catch (e: CancellationException) {
                throw e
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
            } catch (e: CancellationException) {
                throw e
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

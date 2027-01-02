package love.talos.android

import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.platform.LocalFocusManager
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.sessions.*

internal data class SideParent(val root: String, val generation: Long?, val projectId: String?) {
    val prefix get() = requireNotNull(conversationKey(projectId, root)).let { "/side/${it.length}:$it/" }
    fun key(id: String?) = "$prefix$generation/" +
        (id?.let { "session/$it" } ?: "draft")
}

internal fun Snapshot.finalAnswer(): Message? {
    if (activeTurnId != null || interrupted || lastTurnFailed) return null
    val last = completedTurnIds.lastOrNull() ?: return null
    return messages.lastOrNull { it.turnId == last && it.reply != null && it.text.isNotBlank() }
}

internal fun Chat.withAnswer(answer: String): String? {
    if (snapshot == null || snapshot.activeTurnId != null || loading || problem != null ||
        pending != null || sending || answer.isBlank()) return null
    val text = answer.trim().let { if (it.startsWith("/")) "> $it" else it }
    if (draft == text || draft.endsWith("\n\n$text")) return null
    return if (draft.isEmpty()) text else "$draft\n\n$text"
}

/** Only status metadata is retained from the already observed parent conversation. */
internal data class MainStatusSignal(
    val active: String?, val waiting: Boolean, val approval: Boolean,
    val terminal: TerminalTurn?, val generation: Long?,
)

internal fun Snapshot.statusSignal() = MainStatusSignal(
    activeTurnId, waitingForInput,
    pendingAction?.request.let { it is ActionRequest.Sandbox || (it is ActionRequest.Prompt && it.permission) },
    terminalTurn, historyGeneration,
)

internal class MainStatusTracker(initial: MainStatusSignal?) {
    private var previous = initial
    var status by mutableStateOf(initial?.waitingStatus())
        private set

    fun accept(next: MainStatusSignal?) {
        if (next == previous) return
        val old = previous
        previous = next
        status = when {
            next == null -> null
            next.waiting -> next.waitingStatus()
            next.active != null || old == null || old.generation != next.generation -> null
            next.terminal != null && next.terminal.turnId != old.terminal?.turnId ->
                when (next.terminal.outcome) {
                    Outcome.COMPLETED -> MainChatStatus.COMPLETED
                    Outcome.FAILED -> MainChatStatus.FAILED
                    Outcome.INTERRUPTED, Outcome.STOPPED -> MainChatStatus.STOPPED
                    else -> null
                }
            else -> status.takeIf { it == MainChatStatus.COMPLETED || it == MainChatStatus.FAILED || it == MainChatStatus.STOPPED }
        }
    }

    private fun MainStatusSignal.waitingStatus() =
        if (!waiting) null else if (approval) MainChatStatus.APPROVAL else MainChatStatus.WAITING
}

/** Scoped to a root history generation. A status change alone is not evidence of a reply. */
internal class SideDirectory(private val gateway: Gateway, private val root: String) {
    var rows by mutableStateOf<List<SideChat>?>(null)
        private set
    var available by mutableStateOf(false)
        private set
    var unread by mutableStateOf(emptySet<String>())
        private set
    private val seen = mutableMapOf<String, String>()
    private val initialCompletion = mutableMapOf<String, Long>()
    val ordered get() = rows.orEmpty().sortedWith(
        compareByDescending<SideChat> { it.status == SessionChild.Status.WAITING }
            .thenByDescending { it.id in unread }
            .thenByDescending { it.status.active }
            .thenByDescending { it.statusAt }
    )
    private val checksLeft = mutableMapOf<String, Int>()

    fun observed(id: String, snapshot: Snapshot) {
        seen[id] = snapshot.completedTurnIds.lastOrNull() ?: return
        unread -= id
    }

    suspend fun refresh(): Boolean {
        val fresh = try {
            gateway.sideChats(root)
        } catch (error: TalosException) {
            currentCoroutineContext().ensureActive()
            available = false
            if (error.reason == TalosException.Reason.FORBIDDEN || error.reason == TalosException.Reason.UNAUTHORIZED) {
                rows = null
                unread = emptySet()
                seen.clear()
                initialCompletion.clear()
                checksLeft.clear()
                return false
            }
            return true
        }
        currentCoroutineContext().ensureActive()
        available = true
        val previous = rows?.associateBy { it.id }
        rows = fresh
        val ids = fresh.map { it.id }.toSet()
        unread = unread.intersect(ids)
        seen.keys.removeAll(previous.orEmpty().keys - ids)
        checksLeft.keys.retainAll(ids)
        initialCompletion.keys.retainAll(ids)
        if (previous == null) {
            for (row in fresh) if (row.status == SessionChild.Status.COMPLETED) initialCompletion[row.id] = row.statusAt
            return true
        }
        for (row in fresh) {
            if (row.status != SessionChild.Status.COMPLETED) {
                checksLeft.remove(row.id)
                continue
            }
            val old = previous[row.id]
            if (old?.status != row.status || old.statusAt != row.statusAt) checksLeft[row.id] = 3
            val remaining = checksLeft[row.id] ?: continue
            val snapshot = try {
                gateway.snapshot(row.id)
            } catch (_: TalosException) {
                continue
            }
            currentCoroutineContext().ensureActive()
            if (snapshot.activeTurnId != null || snapshot.completedTurnIds.isEmpty()) continue
            if (remaining > 1) checksLeft[row.id] = remaining - 1 else checksLeft.remove(row.id)
            val answer = snapshot.finalAnswer() ?: continue
            // An idle-to-idle update can race a history read of the previous Turn.
            val baseline = initialCompletion[row.id]
            if (baseline != null && row.id !in seen &&
                (answer.reply?.completedAtMs?.div(1000) ?: 0) <= baseline) continue
            if (answer.turnId != seen[row.id]) {
                checksLeft.remove(row.id)
                unread += row.id
            }
        }
        return true
    }
}

@Composable
internal fun rememberSides(detail: Conversation, view: Chat, online: Boolean, computer: String): SideControls? {
    val root = view.sessionId ?: return null
    val snapshot = view.snapshot ?: return null
    if (detail.side != null || detail.project?.available == false || (detail.row?.providerKind ?: view.options?.provider ?: "kernel") != "kernel" ||
        (snapshot.activeTurnId == null && snapshot.completedTurnIds.isEmpty())) return null
    return key(detail, root, snapshot.historyGeneration) {
        val focus = LocalFocusManager.current
        val directory = remember { SideDirectory(detail.gateway, root) }
        var selected by remember { mutableStateOf<Conversation?>(null) }
        val positions = rememberSaveableStateHolder()
        var revision by remember { mutableIntStateOf(0) }
        val owner = LocalLifecycleOwner.current
        LaunchedEffect(owner, online, revision) {
            if (online) owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                while (isActive) {
                    val before = directory.rows.orEmpty()
                    val allowed = directory.refresh()
                    val id = selected?.chat?.value?.sessionId
                    val old = before.find { it.id == id }
                    val current = directory.rows?.find { it.id == id }
                    if (!allowed || (old != null && current == null)) selected = null
                    else selected?.refreshSide(old, current)
                    delay(if (directory.rows.orEmpty().any { it.status.active } || selected != null) 2000 else 10000)
                }
            }
        }
        val child = selected
        if (child != null) key(child) {
            val signal = view.snapshot?.statusSignal()
            val mainStatus = remember(child) { MainStatusTracker(signal) }
            LaunchedEffect(signal) { mainStatus.accept(signal) }
            DisposableEffect(child) {
                detail.setSideVisible(true)
                onDispose {
                    detail.setSideVisible(false)
                    child.close()
                }
            }
            LaunchedEffect(owner, online) {
                if (online) owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                    try {
                        child.visible(true)
                        awaitCancellation()
                    } finally {
                        child.visible(false)
                    }
                }
            }
            val chat by child.chat.collectAsStateWithLifecycle()
            val id = chat.sessionId
            val saved = directory.rows?.find { it.id == id }
            val history = chat.snapshot
            var inherited by remember { mutableStateOf<ProviderSettings?>(null) }
            LaunchedEffect(id, online, chat.sending) {
                if (id == null && online && !chat.sending && chat.pending == null) {
                    inherited = try { detail.gateway.providerSettings(root, "kernel") } catch (_: TalosException) { null }
                }
            }
            LaunchedEffect(id, chat.revision) { revision++ }
            LaunchedEffect(id, history) {
                if (id != null && history != null) directory.observed(id, history)
            }
            val dismiss = { selected = null; revision++; Unit }
            val answer = history?.finalAnswer()?.text
            val canAppend = online && answer != null && view.withAnswer(answer) != null
            SideSheet(dismiss) {
                val content: @Composable () -> Unit = {
                    ConversationScreen(child, chat, computer, online, dismiss, sideInfo = saved, inherited = inherited.takeIf { id == null },
                        mainStatus = mainStatus.status, onMainStatus = dismiss,
                        appendAnswer = if (!canAppend) null else ({ if (detail.appendAnswer(checkNotNull(answer))) dismiss() }))
                }
                if (id == null) content() else positions.SaveableStateProvider(id, content)
            }
        }
        val enabled = online && directory.available && !view.loading && view.problem == null &&
            view.pending == null && !view.sending && selected == null
        SideControls(directory.ordered, directory.unread, enabled) { row, question ->
            if (enabled && selected == null && (row == null || row in directory.rows.orEmpty())) {
                focus.clearFocus()
                val session = detail.child(root, snapshot.historyGeneration, row) ?: return@SideControls
                selected = session
                if (row == null) session.startSide(question) { detail.consumeCommand(view.draft) }
            }
        }
    }
}

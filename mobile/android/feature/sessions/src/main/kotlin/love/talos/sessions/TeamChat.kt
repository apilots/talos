package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import love.talos.ui.TalosHeader
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.storage.Draft
import love.talos.ui.TalosColors
import java.text.DateFormat
import java.util.Date
import java.util.UUID

// Keep the originating exchange and unsent note in memory while visiting a peer.
internal class TeamChatRoute(val member: TeamMember) {
    var contact by mutableStateOf<TeamContact?>(null)
    var collaboration by mutableStateOf(false)
    var peers by mutableStateOf(false)
    var selected by mutableStateOf(emptySet<String>())
    var note by mutableStateOf("")

    fun closePeers() {
        peers = false
        selected = emptySet()
        note = ""
    }
}

@Composable
internal fun TeamChat(
    gateway: Gateway, destination: TeamChatRoute, members: List<TeamMember>, subtitle: String,
    back: () -> Unit, drafts: TeamDrafts, openPeer: (TeamMember) -> Unit,
) {
    val member = destination.member
    val session = member.conversationSessionId
    var restored by remember { mutableStateOf(false) }
    var storageError by remember { mutableStateOf(false) }
    var reserved by remember { mutableStateOf(false) }
    var snapshot by remember { mutableStateOf<Snapshot?>(null) }
    var draft by remember { mutableStateOf("") }
    var request by remember { mutableStateOf(UUID.randomUUID().toString()) }
    var busy by remember { mutableStateOf(false) }
    var failed by remember { mutableStateOf(false) }
    var submission by remember(session) { mutableStateOf<TeamSubmission?>(null) }
    var pendingFollowUp by remember { mutableStateOf(false) }
    var routeChanged by remember { mutableStateOf(false) }
    var uncertain by remember { mutableStateOf(false) }
    var unsupported by remember { mutableStateOf(false) }
    var files by remember { mutableStateOf(emptyList<Attachment>()) }
    var uploading by remember { mutableStateOf(false) }
    var menu by remember { mutableStateOf(false) }
    var library by remember { mutableStateOf(false) }
    var routines by remember { mutableStateOf(false) }
    var revision by remember { mutableIntStateOf(0) }
    var refreshTurn by remember(session) { mutableStateOf<String?>(null) }
    val submittedAction = remember(session) { mutableStateOf<PendingAction?>(null) }
    var stopFailed by remember(session, snapshot?.activeTurnId) { mutableStateOf(false) }
    var provider by remember { mutableStateOf(false) }
    var work by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(session, revision, owner) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            if (snapshot == null) failed = false
            try {
                val id = session ?: throw TalosException(TalosException.Reason.UNAVAILABLE)
                var attempts = 0
                do {
                    reserved = !gateway.verifyPrimary(member, id)
                    if (!restored) {
                        val saved = try {
                            drafts.restore(member)
                        } catch (cancel: CancellationException) {
                            throw cancel
                        } catch (_: Exception) {
                            storageError = true
                            throw TalosException(TalosException.Reason.UNAVAILABLE)
                        }
                        draft = saved.text
                        files = saved.files
                        pendingFollowUp = saved.activeTurn != null
                        saved.requestId?.let { request = it; uncertain = true }
                        restored = true
                        storageError = false
                    }
                    if (reserved) {
                        snapshot = null
                        failed = false
                    } else gateway.observePrimary(id).collect { tail ->
                        val fresh = refreshTurn?.let { gateway.refreshHandoff(id, tail, it) } ?: tail
                        ensureActive()
                        if (fresh.olderThan(snapshot)) return@collect
                        refreshTurn = null
                        val next = fresh.primaryHistory(snapshot)
                        snapshot = next
                        failed = false
                        if (submittedAction.value != next.pendingAction) submittedAction.value = null
                        if (!busy && submission?.published(next) == true) submission = null
                    }
                    // A receipt can precede both session creation and the first
                    // public message. Retry reads only, never replay the POST.
                    if (submission != null && !busy) {
                        if (++attempts > 5) throw TalosException(TalosException.Reason.UNAVAILABLE)
                        delay(400L * attempts)
                    } else {
                        attempts = 0
                        delay(8000)
                    }
                } while (isActive)
            } catch (error: TalosException) {
                ensureActive()
                failed = true
                // Keep verified public messages visible on a transient disconnection only.
                if (!error.transientReadFailure) {
                    snapshot = null
                } else if (session != null && !storageError) {
                    // The effect is cancelled on backgrounding or a manual retry.
                    delay(5000)
                    revision++
                }
            }
        }
    }
    val state = snapshot
    val resuming = submittedAction.value != null && submittedAction.value == state?.pendingAction
    val display = remember(state) { state?.copy(messages = state.teamMessages()) }
    // Idle SSE can stay open while admission waits for the first history row.
    LaunchedEffect(session, submission, busy, owner) {
        val pending = submission ?: return@LaunchedEffect
        if (busy || session == null) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            // Restart only a stalled subscription. Short retries can cancel
            // the initial history and active-turn reads on every relay hop.
            repeat(5) {
                delay(4000L)
                if (submission != pending || failed) return@repeatOnLifecycle
                revision++
            }
        }
    }
    val outgoing = submission?.takeUnless { failed || state?.let(it::published) == true }?.draft
    val sending = busy && outgoing != null
    val awaitingReply = !failed && (resuming || state?.awaitingReply() == true || (outgoing != null && !sending))
    // Detect a silent stream without replacing a newer event with an older read.
    LaunchedEffect(session, revision, owner, state?.activeTurnId, failed) {
        if (session == null || state?.activeTurnId == null || failed) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (isActive) {
                val previous = snapshot ?: break
                delay(8000)
                if (snapshot !== previous) continue
                val fresh = try {
                    if (gateway.verifyPrimary(member, session)) gateway.snapshot(session) else null
                } catch (_: TalosException) { null }
                ensureActive()
                if (fresh?.olderThan(previous) == true) continue
                if (snapshot === previous && fresh?.primaryHistory(previous) != previous) {
                    revision++
                    break
                }
            }
        }
    }
    val links = remember(state, member.id) { state?.teamLinks(member.id).orEmpty() }
    val established = state != null && !failed && !reserved
    val queue = if (established) rememberTeamQueue(gateway, member, state?.activeTurnId, revision) else null
    val route = state.teamRoute(queue?.policy)
    val ready = restored && !busy && !failed && !resuming && state?.reconnecting != true && (reserved || state != null) && queue?.busy != true
    val canSend = sideQuestion(draft) == null && ready && submission == null && state?.cancelling != true && state?.compacting != true && !uploading && !pendingFollowUp &&
        (state?.activeTurnId == null || (route != null && files.isEmpty() && !uncertain))
    val canContact = canSend && draft.isEmpty() && files.isEmpty() &&
        member.enabled && member.available && members.size > 1
    fun edit(text: String, attachments: List<Attachment>) {
        if (!restored || busy || (draft == text && files == attachments)) return
        request = UUID.randomUUID().toString()
        draft = text
        files = attachments
        unsupported = false
        pendingFollowUp = false
        routeChanged = false
        uncertain = false
        val write = drafts.save(member, Draft(text, files = attachments))
        scope.launch { storageError = !write.await() }
    }
    fun editQuestion(turn: String): (() -> Unit)? {
        fun question(): String? {
            val current = snapshot ?: return null
            if (current !== state || !established || !links.any { it.turn == turn && it.failure != null }) return null
            val writable = member.enabled && member.available && restored && !busy && !failed && !reserved &&
                !storageError && !uncertain && !pendingFollowUp && !uploading && queue?.busy != true
            return current.teamQuestion(turn, writable, draft, files)
        }
        val original = question() ?: return null
        return { if (question() == original) edit(original, emptyList()) }
    }
    fun send() {
        val id = session ?: return
        val turn = state?.activeTurnId
        if (busy || failed || !canSend || snapshot?.activeTurnId != turn || uploading ||
            (draft.isBlank() && files.isEmpty())) return
        busy = true
        routeChanged = false
        val pending = Draft(draft, request, files = files, activeTurn = turn, route = route)
        if (turn == null) {
            val known = state?.completedTurnIds.orEmpty() + state?.messages.orEmpty().map { it.turnId }
            submission = TeamSubmission(pending, known)
        }
        scope.launch {
            try {
                if (turn != null) {
                    // Recheck both the actor and the chosen route before persisting a pending follow-up.
                    val fresh = try {
                        if (gateway.verifyPrimary(member, id)) gateway.followUpPolicy(member.providerKind) else null
                    } catch (_: TalosException) {
                        null
                    }
                    queue?.policy = fresh
                    if (route == null || snapshot?.activeTurnId != turn || route != snapshot.teamRoute(fresh)) {
                        routeChanged = true
                        return@launch
                    }
                }
                storageError = !drafts.save(member, pending).await()
                if (storageError) {
                    submission = null
                    return@launch
                }
                if (turn != null) {
                    gateway.followUp(id, turn, request, draft, checkNotNull(route))
                    queue?.let { it.revision++ }
                } else {
                    val result = if (files.isEmpty()) gateway.sendAgentAdmission(member, draft, request)
                        else gateway.sendAgentFiles(member, draft, request, files)
                    if (result.status !in setOf(AdmissionStatus.ACCEPTED, AdmissionStatus.PENDING)) {
                        throw TalosException(TalosException.Reason.INVALID_RESPONSE)
                    }
                    val accepted = submission?.copy(draft = pending.copy(acceptedTurn = result.turnId), messageId = result.messageId)
                    submission = accepted?.takeUnless { snapshot?.let(it::published) == true }
                }
                reserved = false
                draft = ""
                files = emptyList()
                uncertain = false
                unsupported = false
                request = UUID.randomUUID().toString()
                storageError = !drafts.save(member, Draft()).await()
                if (turn == null) revision++
            } catch (error: TalosException) {
                submission = null
                unsupported = error.code == "unsupportedAttachment"
                pendingFollowUp = turn != null
                uncertain = !unsupported
                revision++
            } finally {
                busy = false
            }
        }
    }
    var stopping by remember(session, state?.activeTurnId) { mutableStateOf(false) }
    val live = if (resuming) state?.copy(waitingForInput = false, pendingAction = null, pendingUserAction = false) else state
    val activity = rememberTeamProgress(gateway, member, live.takeIf { established }, sending || awaitingReply,
        retrying = uncertain && sending, stopping = stopping, sheet = destination.collaboration, revision = revision)
    val detail = if (activity.status == AgentStatus.IDLE) subtitle else stringResource(activity.status.label) + " · " + subtitle
    TalosHeader(member.name, stringResource(R.string.chat_back), back, detail, portrait = {
        TeamAvatar(gateway, member.metadata, 36.dp, activity.status, interactive = true)
    }) {
        Box {
            IconButton(onClick = { menu = true }) {
                Icon(Icons.Default.MoreHoriz, stringResource(R.string.chat_more),
                    Modifier.size(44.dp).background(TalosColors.light, CircleShape).padding(10.dp))
            }
            DropdownMenu(menu, onDismissRequest = { menu = false }) {
                @Composable
                fun choice(label: Int, enabled: Boolean, show: () -> Unit) {
                    DropdownMenuItem(text = { Text(stringResource(label)) }, enabled = enabled,
                        onClick = { menu = false; show() })
                }
                choice(R.string.team_collaboration, established) { destination.collaboration = true }
                choice(R.string.team_peers, ready && members.size > 1) { destination.peers = true }
                choice(R.string.provider_model_title, established && !busy) { provider = true }
                choice(R.string.team_library, established) { library = true }
                choice(R.string.team_work, true) { work = true }
                choice(R.string.team_routines, established) { routines = true }
                choice(R.string.team_refresh, !busy) { revision++ }
            }
        }
    }
    val progress = when {
        awaitingReply -> R.string.chat_thinking
        sending -> R.string.chat_sending
        else -> null
    }
    val turn = state?.activeTurnId
    val canStop = !failed && turn != null && state.stopTarget(submission) == turn
    var confirmStop by remember(session, turn, canStop) { mutableStateOf(false) }
    if (confirmStop && canStop && session != null) {
        AlertDialog(
            onDismissRequest = { confirmStop = false },
            title = { Text(stringResource(R.string.chat_stop_task)) },
            dismissButton = {
                TextButton(onClick = { confirmStop = false }) { Text(stringResource(R.string.chat_cancel)) }
            },
            confirmButton = {
                TextButton(enabled = ready && !state.cancelling, onClick = {
                    confirmStop = false
                    if (snapshot?.stopTarget(submission) != turn || busy) return@TextButton
                    busy = true
                    stopping = true
                    scope.launch {
                        try {
                            stopFailed = gateway.stop(session, turn) == StopOutcome.CLEANUP_UNCONFIRMED
                        } catch (_: TalosException) {
                            stopFailed = true
                        } finally {
                            revision++
                            stopping = false
                            busy = false
                        }
                    }
                }) { Text(stringResource(R.string.chat_stop), color = MaterialTheme.colorScheme.error) }
            },
        )
    }
    Column(Modifier.fillMaxSize().imePadding()) {
        ActiveMembers(gateway, members, activity.members) { destination.collaboration = true }
        Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.Center) {
            when {
                failed && state == null -> TextButton(onClick = { revision++ }) { Text(stringResource(R.string.worker_retry)) }
                state == null && outgoing != null -> Transcript(emptyList(), member.providerKind, outgoing.text, sending,
                    { gateway.loadAttachment(it) }, { gateway.attachment(it) }, pendingFiles = outgoing.files,
                    replyProgress = progress)
                state == null && !reserved -> CircularProgressIndicator()
                state == null || display == null || session == null || (display.messages.isEmpty() && links.isEmpty() &&
                    state.olderCursor == null && outgoing == null && turn == null) ->
                    Text(stringResource(R.string.team_primary, member.name), color = TalosColors.muted)
                else -> WorkersTranscript(gateway, session, display, member.providerKind,
                    { gateway.loadAttachment(it) }, { gateway.attachment(it) }, { snapshot }, { snapshot = it },
                    TeamTranscript(gateway, member, members, state.completedTurnIds + listOfNotNull(state.activeTurnId),
                        links, ::editQuestion) { destination.contact = it }, pendingText = outgoing?.text,
                    pendingFiles = outgoing?.files.orEmpty(), replyProgress = progress)
            }
        }
        Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            queue?.ActivityBar(subtitle, member.providerKind, state,
                ready && member.enabled && member.available && !uncertain && submission == null, { revision++ },
                { gateway.loadAttachment(it) }, { gateway.attachment(it) })
            if (failed && state != null) TextButton(onClick = { revision++ }) { Text(stringResource(R.string.worker_retry)) }
            if (stopFailed) Text(stringResource(R.string.team_action_failed), color = TalosColors.gold)
            if (!failed && state?.awaitingAction == true) TeamApproval(gateway, state, submittedAction) { revision++ }
            if (pendingFollowUp) Text(stringResource(R.string.team_follow_pending), color = TalosColors.gold)
            else if (turn != null && files.isNotEmpty()) Text(stringResource(R.string.team_follow_files), color = TalosColors.muted)
            else if (routeChanged || (turn != null && !state.cancelling && !state.compacting && queue?.policyFailureTurn == turn)) {
                TextButton(onClick = { routeChanged = false; revision++ }) { Text(stringResource(R.string.team_follow_check)) }
            }
            if (storageError) Text(stringResource(R.string.team_storage_failed), color = TalosColors.gold)
            if (unsupported) Text(stringResource(R.string.attach_model_unsupported), color = TalosColors.gold)
            else if (uncertain && !pendingFollowUp) Text(stringResource(R.string.team_send_failed), color = TalosColors.gold)
            if (!member.enabled || !member.available || session == null) {
                Text(stringResource(R.string.team_unavailable), color = TalosColors.muted)
            } else {
                ChatComposer(
                    draft = if (outgoing == null) draft else "", provider = member.providerKind,
                    sending = busy && !stopping, hasPendingMessage = !restored || outgoing != null,
                    canSend = canSend, route = route, recipient = member.name, replyProgress = progress,
                    onPeers = if (members.size > 1 && ready) ({ destination.peers = true }) else null,
                    onStop = if (canStop) ({ confirmStop = true }) else null,
                    stopping = stopping || state?.cancelling == true,
                    onDraft = { edit(it, files) }, onSend = ::send,
                    attachments = if (outgoing == null) files else emptyList(),
                    uploadAttachment = { name, bytes -> gateway.uploadAttachment(name, bytes) },
                    loadAttachment = { gateway.loadAttachment(it) }, resolveAttachment = { gateway.attachment(it) },
                    onAttach = { file -> if (files.none { it.id == file.id }) edit(draft, files + file) },
                    onRemoveAttachment = { edit(draft, files - it) },
                    computerFiles = { gateway.computerFiles(null, it) },
                    onUploadBusy = { uploading = it },
                    allowModes = false,
                    commands = CommandsContext(gateway, session, member.providerKind, state, false,
                        { revision++ }, if (established) ({ provider = true }) else null),
                )
            }
        }
    }
    if (library && established) TeamLibrary(gateway, member) { library = false }
    if (routines && established) TeamRoutines(gateway, member, subtitle) { routines = false }
    if (provider && session != null && state != null) {
        ProviderSheet(gateway, subtitle, session, member.providerKind, null,
            !ready || state.activeTurnId != null, {}, { provider = false }, agentId = member.id)
    }
    if (destination.peers) TeamPeers(gateway, destination, members, activity.members, canContact, openPeer) { message ->
        if (canContact && draft.isEmpty() && files.isEmpty() && snapshot?.activeTurnId == state?.activeTurnId) {
            edit(message, emptyList())
            send()
        }
        destination.closePeers()
    }
    if (work) TeamWork(gateway, member) { work = false }
    val primary = session
    if ((destination.collaboration || destination.contact != null) && primary != null && established) {
        TeamActivity(gateway, primary, destination, members, activity, links.flatMap { it.contacts },
            state?.teamReceipts.orEmpty().handoffs(), remember(state) { state?.requestTitles().orEmpty() }, openPeer) { requestId ->
            val history = snapshot?.teamReceipts.orEmpty()
            val event = history.handoffs()[requestId]
            refreshTurn = history.lastOrNull { it.id == event }?.turnId
            revision++
        }
    }
}

@Composable
private fun TeamApproval(
    gateway: Gateway, snapshot: Snapshot, submitted: MutableState<PendingAction?>, refresh: () -> Unit,
) {
    val action = snapshot.pendingAction
    var submitting by remember(action) { mutableStateOf(false) }
    var failed by remember(action) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    when {
        action == null -> Text(stringResource(R.string.chat_waiting), color = TalosColors.gold)
        submitted.value == action -> Text(stringResource(R.string.team_ack))
        else -> ApprovalCard(action, submitting, failed) { current, answer ->
            if (!submitting && submitted.value != action && current == action) {
                submitting = true
                scope.launch {
                    try {
                        gateway.resolve(current, answer)
                        submitted.value = current
                    } catch (_: TalosException) {
                        failed = true
                    } finally {
                        submitting = false
                        refresh()
                    }
                }
            }
        }
    }
}

@Composable
private fun TeamWork(
    gateway: Gateway, member: TeamMember, initial: SessionSummary? = null, close: () -> Unit,
) {
    var selected by remember { mutableStateOf(initial) }
    var rows by remember { mutableStateOf<List<SessionSummary>?>(null) }
    var state by remember { mutableStateOf<Snapshot?>(null) }
    var revision by remember { mutableIntStateOf(0) }
    var failed by remember { mutableStateOf(false) }
    val owner = LocalLifecycleOwner.current
    val row = selected
    val submitted = remember(row) { mutableStateOf<PendingAction?>(null) }
    LaunchedEffect(row, revision, owner) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            failed = false
            try {
                if (row == null) rows = gateway.agentWork(member)
                else while (isActive) {
                    state = gateway.workStatus(member, row.id)
                    delay(if (state?.activeTurnId == null) 12000 else 3000)
                }
            } catch (error: TalosException) {
                ensureActive()
                state = null
                failed = true
                if (error.transientReadFailure) {
                    delay(5000)
                    revision++
                }
            }
        }
    }
    WorkersSheet(stringResource(R.string.team_work), close, if (row == null || initial != null) null else ({ selected = null })) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            val status = state
            when {
                failed -> TextButton(onClick = { revision++ }) { Text(stringResource(R.string.worker_retry)) }
                row != null -> Column(Modifier.verticalScroll(rememberScrollState())) {
                    Text(member.name, color = TalosColors.muted)
                    Text(row.title.ifBlank { stringResource(R.string.team_untitled) }, fontSize = 20.sp)
                    Text(DateFormat.getDateTimeInstance().format(Date(row.lastActivity)), color = TalosColors.muted)
                    when {
                        status == null -> CircularProgressIndicator()
                        status.waitingForInput -> TeamApproval(gateway, status, submitted) { revision++ }
                        else -> Text(stringResource(if (status.activeTurnId != null) R.string.chat_running else R.string.team_idle))
                    }
                    TextButton(onClick = close) { Text(stringResource(R.string.team_primary, member.name)) }
                }
                rows == null -> CircularProgressIndicator()
                rows.isNullOrEmpty() -> Text(stringResource(R.string.team_no_work))
                else -> LazyColumn {
                    items(rows.orEmpty(), key = { it.id }) { item ->
                        TextButton(onClick = { state = null; selected = item }) {
                            Text(item.title.ifBlank { stringResource(R.string.team_untitled) }, Modifier.weight(1f))
                            Text(stringResource(if (item.hasActiveTurn) R.string.chat_running else R.string.team_idle))
                        }
                    }
                }
            }
        }
    }
}

private data class TeamCancellation(val requestId: String, val branch: TeamDelegation? = null)

@Composable
private fun TeamActivity(
    gateway: Gateway, session: String, destination: TeamChatRoute, members: List<TeamMember>,
    activity: TeamProgress, contacts: List<TeamContact>, handoffs: Map<String, String>, titles: Map<String, String>,
    openPeer: (TeamMember) -> Unit, reload: (String) -> Unit,
) {
    val source = destination.member
    val branches = activity.branches
    val rows = branches.snapshot?.items
    val groups = remember(rows, handoffs) { rows.orEmpty().requestGroups(handoffs.keys) }
    var awaiting by remember { mutableStateOf<Pair<TeamMember, SessionSummary>?>(null) }
    var cancel by remember { mutableStateOf<TeamCancellation?>(null) }
    var cancelFailed by remember { mutableStateOf(false) }
    val request = destination.contact
    var messages by remember(request) { mutableStateOf<List<TeamMessage>?>(null) }
    var exchangeFailed by remember(request) { mutableStateOf(false) }
    val failed = if (request == null) branches.failed else exchangeFailed
    var busy by remember { mutableStateOf(false) }
    var revision by remember { mutableIntStateOf(0) }
    val owner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    val history = rememberLazyListState()
    fun name(id: String) = members.find { it.id == id }?.name ?: id
    LaunchedEffect(request, revision, busy, owner) {
        if (busy || request == null) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            exchangeFailed = false
            try {
                while (isActive) {
                    val result = gateway.exchange(session, request.request)
                    ensureActive()
                    messages = result.filter(request::includes)
                    delay(5000)
                }
            } catch (error: TalosException) {
                ensureActive()
                messages = null
                exchangeFailed = true
                if (error.transientReadFailure) {
                    delay(5000)
                    revision++
                }
            }
        }
    }
    val waiting = awaiting
    if (waiting != null) {
        TeamWork(gateway, waiting.first, waiting.second) { awaiting = null }
        return
    }
    cancel?.let { target ->
        val branch = target.branch
        val label = stringResource(if (branch == null) R.string.team_stop_request else R.string.team_cancel)
        val group = groups[target.requestId]
        val current = group != null && (branch == null || branch in group)
        AlertDialog(onDismissRequest = { cancel = null }, title = { Text(label) },
            text = {
                Text(if (branch != null) branch.label(name(branch.agentId), group.orEmpty())
                    else stringResource(R.string.team_stop_request_detail, titles[target.requestId] ?: target.requestId))
            }, dismissButton = {
                TextButton(onClick = { cancel = null }) { Text(stringResource(R.string.chat_back)) }
            }, confirmButton = {
                TextButton(enabled = !busy && !failed && current, onClick = {
                    cancel = null
                    if (!busy && current && !failed) {
                        busy = true
                        branches.cancelling = true
                        scope.launch {
                            try {
                                if (branch == null) {
                                    val outcome = gateway.interruptRequest(session, target.requestId)
                                    cancelFailed = outcome == StopOutcome.CLEANUP_UNCONFIRMED
                                } else {
                                    val next = gateway.delegationSnapshot(session, branch.id)
                                    ensureActive()
                                    branches.accept(next, android.os.SystemClock.elapsedRealtime())
                                    cancelFailed = false
                                }
                            } catch (_: TalosException) {
                                cancelFailed = true
                            } finally {
                                branches.cancelling = false
                                branches.revision++
                                busy = false
                                reload(target.requestId)
                            }
                        }
                    }
                }) { Text(label, color = MaterialTheme.colorScheme.error) }
            })
    }
    WorkersSheet(stringResource(if (request == null) R.string.team_collaboration else R.string.team_exchange),
        onDismiss = { destination.contact = null; destination.collaboration = false },
        back = if (request != null && destination.collaboration) ({ destination.contact = null }) else null) {
        // Keep the sheet anchor stable when the first network page replaces the spinner.
        Column(Modifier.fillMaxWidth().fillMaxHeight(.62f).padding(horizontal = 20.dp)) {
            if (cancelFailed) Text(stringResource(R.string.team_action_failed), color = TalosColors.gold)
            when {
                failed && request != null -> TextButton(onClick = { revision++ }) { Text(stringResource(R.string.worker_retry)) }
                request != null -> {
                    val lines = messages
                    if (lines == null) CircularProgressIndicator()
                    else TeamExchange(source, members.find { it.id == request.peer }, request, lines, openPeer) {
                        TeamAvatar(gateway, it?.metadata, 36.dp, it?.avatarStatus(), interactive = true)
                    }
                }
                else -> LazyColumn(state = history) {
                    if (failed) item {
                        TextButton(onClick = { branches.revision++ }) { Text(stringResource(R.string.worker_retry)) }
                    } else if (rows == null) item { CircularProgressIndicator() }
                    else if (groups.isEmpty() && contacts.isEmpty()) item {
                        Text(stringResource(R.string.team_no_collaboration))
                    }
                    for ((requestId, group) in groups) {
                        item(key = "request:$requestId") {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Text(titles[requestId] ?: stringResource(R.string.team_request, requestId),
                                    Modifier.weight(1f), maxLines = 2, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                                TextButton(enabled = !busy && !failed, onClick = { cancel = TeamCancellation(requestId) }) {
                                    Text(stringResource(R.string.team_stop_request), color = MaterialTheme.colorScheme.error)
                                }
                            }
                        }
                        items(group, key = { "active:${it.id}" }) { row ->
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                members.find { it.id == row.agentId }?.let { peer ->
                                    TeamAvatar(gateway, peer.metadata, 36.dp, peer.avatarStatus(team = activity.members[peer.id]))
                                }
                                Text(row.label(name(row.agentId), group), fontSize = 18.sp)
                            }
                            Text(stringResource(when {
                                row.waitingSessionIds.isNotEmpty() -> R.string.team_waiting
                                row.queued -> R.string.worker_queued
                                else -> R.string.chat_running
                            }), color = TalosColors.muted)
                            for (id in row.waitingSessionIds) {
                                TextButton(enabled = !busy, onClick = {
                                    busy = true
                                    scope.launch {
                                        try {
                                            // The waiting action may belong to a downstream member.
                                            for (candidate in members.sortedByDescending { it.id == row.agentId }) {
                                                val work = gateway.agentWork(candidate).find { it.id == id } ?: continue
                                                awaiting = candidate to work
                                                break
                                            }
                                            cancelFailed = awaiting == null
                                        } catch (_: TalosException) {
                                            cancelFailed = true
                                        } finally {
                                            busy = false
                                        }
                                    }
                                }) { Text(stringResource(R.string.team_untitled).disambiguated(id, row.waitingSessionIds.size > 1), maxLines = 1) }
                            }
                            Row {
                                TextButton(enabled = !busy, onClick = { destination.contact = TeamContact(source.id, row.requestId, row.agentId) }) {
                                    Text(stringResource(R.string.team_exchange), color = TalosColors.blue)
                                }
                                TextButton(enabled = !busy && !failed, onClick = { cancel = TeamCancellation(requestId, row) }) { Text(stringResource(R.string.team_cancel), color = MaterialTheme.colorScheme.error) }
                            }
                            HorizontalDivider(color = TalosColors.line)
                        }
                    }
                    items(contacts.asReversed(), key = { it.key }) { item ->
                        TeamContactLink(item, members) { destination.contact = it }
                    }
                }
            }
        }
    }
}

@Composable
private fun TeamPeers(
    gateway: Gateway, destination: TeamChatRoute, roster: List<TeamMember>, statuses: Map<String, AgentStatus>, enabled: Boolean,
    openPeer: (TeamMember) -> Unit, forward: (String) -> Unit,
) {
    val member = destination.member
    val selected = destination.selected
    val note = destination.note
    var busy by remember { mutableStateOf(false) }
    var failed by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val currentForward by rememberUpdatedState(forward)
    val permitted by rememberUpdatedState(enabled)
    val peers = roster.filter {
        it.id != member.id && it.teamId == member.teamId && it.agentRef.nodeId == member.agentRef.nodeId
    }
    val recipients = peers.filter { it.id in selected }
    val targets = recipients.joinToString { "${it.name} (${it.id})" }
    val message = stringResource(R.string.team_forward, targets, note.trim())
    WorkersSheet(stringResource(R.string.team_peers), destination::closePeers) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp).imePadding().verticalScroll(rememberScrollState())) {
            peers.forEach { peer ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(peer.id in selected, enabled = peer.enabled && peer.available && !busy,
                        onCheckedChange = { destination.selected = if (it) destination.selected + peer.id else destination.selected - peer.id })
                    TeamAvatar(gateway, peer.metadata, 30.dp, peer.avatarStatus(team = statuses[peer.id]))
                    Text(peer.name, Modifier.weight(1f).padding(horizontal = 8.dp))
                    TextButton(enabled = !busy && peer.conversationSessionId != null, onClick = { openPeer(peer) }) {
                        Text(stringResource(R.string.team_primary, peer.name))
                    }
                }
            }
            if (recipients.isNotEmpty()) {
                Text(stringResource(R.string.team_recipients, member.name, targets), color = TalosColors.dim)
            }
            OutlinedTextField(note, { destination.note = it }, Modifier.fillMaxWidth(), enabled = !busy,
                label = { Text(stringResource(R.string.team_note)) })
            if (!enabled) Text(stringResource(R.string.team_forward_unavailable), color = TalosColors.muted)
            if (failed) Text(stringResource(R.string.team_verify_failed), color = TalosColors.gold)
            Button(enabled = enabled && !busy && recipients.isNotEmpty() && note.isNotBlank(), onClick = {
                busy = true
                scope.launch {
                    try {
                        val fresh = gateway.teamMembers(member.teamId)
                        ensureActive()
                        if (permitted && validRecipients(member, recipients, fresh)) currentForward(message)
                        else failed = true
                    } catch (_: TalosException) {
                        failed = true
                    } finally {
                        busy = false
                    }
                }
            }) { Text(stringResource(R.string.team_insert)) }
        }
    }
}

internal fun validRecipients(member: TeamMember, recipients: List<TeamMember>, fresh: List<TeamMember>): Boolean =
    recipients.isNotEmpty() && recipients.none { it.id == member.id } && (recipients + member).all { expected ->
        val current = fresh.singleOrNull { it.agentRef == expected.agentRef }
        current != null && current.agentRef.nodeId == member.agentRef.nodeId &&
            current.teamId == member.teamId && expected.teamId == member.teamId &&
            current.name == expected.name && current.conversationSessionId == expected.conversationSessionId &&
            current.enabled && current.available
    }

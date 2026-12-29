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
    var provider by remember { mutableStateOf(false) }
    var work by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(session, revision, owner) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            failed = false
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
                    if (reserved) snapshot = null
                    else gateway.observe(id).collect { fresh ->
                        ensureActive()
                        snapshot = fresh.preservingHistory(snapshot)
                        if (submission?.published(fresh) == true) submission = null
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
            } catch (_: TalosException) {
                failed = true
                snapshot = null
            }
        }
    }
    val state = snapshot
    val outgoing = submission?.draft?.takeUnless { failed }
    val sending = busy && outgoing != null
    val awaitingReply = !failed && (state?.awaitingReply() == true ||
        (outgoing != null && !sending && state?.activeTurnId == null))
    // Detect a silent stream without replacing a newer event with an older read.
    LaunchedEffect(session, revision, owner, state?.activeTurnId) {
        if (session == null || state?.activeTurnId == null) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (isActive) {
                val previous = snapshot ?: break
                delay(8000)
                if (snapshot !== previous) continue
                val fresh = try {
                    if (gateway.verifyPrimary(member, session)) gateway.snapshot(session) else null
                } catch (_: TalosException) { null }
                ensureActive()
                if (snapshot === previous && fresh?.preservingHistory(previous) != previous) {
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
    val ready = restored && !busy && !failed && (reserved || state != null) && queue?.busy != true
    val canSend = ready && submission == null && state?.cancelling != true && !uploading && !pendingFollowUp &&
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
                } else if (files.isEmpty()) gateway.sendAgent(member, draft, request)
                else {
                    val result = gateway.sendAgentFiles(member, draft, request, files)
                    if (result.status !in setOf(AdmissionStatus.ACCEPTED, AdmissionStatus.PENDING)) {
                        throw TalosException(TalosException.Reason.INVALID_RESPONSE)
                    }
                    submission = submission?.copy(draft = pending.copy(acceptedTurn = result.turnId))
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
    TalosHeader(member.name, stringResource(R.string.chat_back), back, subtitle) {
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
    val canStop = turn != null && !state.waitingForInput && state.pendingAction == null
    var confirmStop by remember(session, turn, canStop) { mutableStateOf(false) }
    var stopping by remember(session, turn) { mutableStateOf(false) }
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
                    if (snapshot?.activeTurnId != turn || busy) return@TextButton
                    busy = true
                    stopping = true
                    scope.launch {
                        try {
                            gateway.stop(session, turn)
                            revision++
                        } catch (_: TalosException) {
                            failed = true
                        } finally {
                            stopping = false
                            busy = false
                        }
                    }
                }) { Text(stringResource(R.string.chat_stop), color = MaterialTheme.colorScheme.error) }
            },
        )
    }
    Column(Modifier.fillMaxSize().imePadding()) {
        Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.Center) {
            when {
                failed -> TextButton(onClick = { revision++ }) { Text(stringResource(R.string.worker_retry)) }
                state == null && outgoing != null -> Transcript(emptyList(), member.providerKind, outgoing.text, sending,
                    { gateway.loadAttachment(it) }, { gateway.attachment(it) }, pendingFiles = outgoing.files,
                    replyProgress = progress)
                state == null && !reserved -> CircularProgressIndicator()
                state == null || session == null || (state.messages.isEmpty() && links.isEmpty() &&
                    state.olderCursor == null && outgoing == null && turn == null) ->
                    Text(stringResource(R.string.team_primary, member.name), color = TalosColors.muted)
                else -> WorkersTranscript(gateway, session, state, member.providerKind,
                    { gateway.loadAttachment(it) }, { gateway.attachment(it) }, { snapshot }, { snapshot = it },
                    TeamTranscript(gateway, member, members, state.completedTurnIds + listOfNotNull(state.activeTurnId),
                        links, ::editQuestion) { destination.contact = it }, pendingText = outgoing?.text,
                    pendingFiles = outgoing?.files.orEmpty(), replyProgress = progress)
            }
        }
        Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            queue?.ActivityBar(subtitle, member.providerKind, state,
                ready && member.enabled && member.available && !uncertain, { revision++ },
                { gateway.loadAttachment(it) }, { gateway.attachment(it) })
            if (state?.waitingForInput == true) TeamApproval(gateway, state) { revision++ }
            if (pendingFollowUp) Text(stringResource(R.string.team_follow_pending), color = TalosColors.gold)
            else if (turn != null && files.isNotEmpty()) Text(stringResource(R.string.team_follow_files), color = TalosColors.muted)
            else if (routeChanged || (turn != null && route == null && !state.cancelling && (queue?.queue != null || Panel.QUEUE in queue?.failures.orEmpty()))) {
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
    if (destination.peers) TeamPeers(gateway, destination, members, canContact, openPeer) { message ->
        if (canContact && draft.isEmpty() && files.isEmpty() && snapshot?.activeTurnId == state?.activeTurnId) {
            edit(message, emptyList())
            send()
        }
        destination.closePeers()
    }
    if (work) TeamWork(gateway, member) { work = false }
    val primary = session
    if ((destination.collaboration || destination.contact != null) && primary != null && established) {
        TeamActivity(gateway, primary, destination, members, links.flatMap { it.contacts }, openPeer)
    }
}

@Composable
private fun TeamApproval(gateway: Gateway, snapshot: Snapshot, refresh: () -> Unit) {
    val action = snapshot.pendingAction
    var submitting by remember(action) { mutableStateOf(false) }
    var submitted by remember(action) { mutableStateOf(false) }
    var failed by remember(action) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    when {
        action == null -> Text(stringResource(R.string.chat_waiting), color = TalosColors.gold)
        submitted -> Text(stringResource(R.string.team_ack))
        else -> ApprovalCard(action, submitting, failed) { current, answer ->
            if (!submitting && !submitted && current == action) {
                submitting = true
                scope.launch {
                    try {
                        gateway.resolve(current, answer)
                        submitted = true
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
    LaunchedEffect(row, revision, owner) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            failed = false
            try {
                if (row == null) rows = gateway.agentWork(member)
                else while (isActive) {
                    state = gateway.workStatus(member, row.id)
                    delay(if (state?.activeTurnId == null) 12000 else 3000)
                }
            } catch (_: TalosException) {
                state = null
                failed = true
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
                        status.waitingForInput -> TeamApproval(gateway, status) { revision++ }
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

@Composable
private fun TeamActivity(
    gateway: Gateway, session: String, destination: TeamChatRoute, members: List<TeamMember>,
    contacts: List<TeamContact>, openPeer: (TeamMember) -> Unit,
) {
    val source = destination.member
    var rows by remember { mutableStateOf<List<TeamDelegation>?>(null) }
    var awaiting by remember { mutableStateOf<Pair<TeamMember, SessionSummary>?>(null) }
    var cancel by remember { mutableStateOf<TeamDelegation?>(null) }
    var cancelFailed by remember { mutableStateOf(false) }
    val request = destination.contact
    var messages by remember(request) { mutableStateOf<List<TeamMessage>?>(null) }
    var failed by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var revision by remember { mutableIntStateOf(0) }
    val owner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    val history = rememberLazyListState()
    fun name(id: String) = members.find { it.id == id }?.name ?: id
    LaunchedEffect(request, revision, busy, owner) {
        if (busy) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            failed = false
            try {
                while (isActive) {
                    if (request == null) rows = gateway.delegations(session)
                    else {
                        val result = gateway.exchange(session, request.request)
                        ensureActive()
                        messages = result.filter(request::includes)
                    }
                    delay(5000)
                }
            } catch (_: TalosException) {
                ensureActive()
                if (request == null) rows = null else messages = null
                failed = true
            }
        }
    }
    val waiting = awaiting
    if (waiting != null) {
        TeamWork(gateway, waiting.first, waiting.second) { awaiting = null }
        return
    }
    cancel?.let { item ->
        AlertDialog(onDismissRequest = { cancel = null }, title = { Text(stringResource(R.string.team_cancel)) },
            text = { Text(name(item.agentId)) }, dismissButton = {
                TextButton(onClick = { cancel = null }) { Text(stringResource(R.string.chat_back)) }
            }, confirmButton = {
                TextButton(enabled = !busy && !failed && item in rows.orEmpty(), onClick = {
                    cancel = null
                    if (!busy && item in rows.orEmpty()) {
                        busy = true
                        scope.launch {
                            try {
                                rows = gateway.delegations(session, item.id)
                                cancelFailed = false
                            } catch (_: TalosException) {
                                cancelFailed = true
                            } finally {
                                busy = false
                            }
                        }
                    }
                }) { Text(stringResource(R.string.team_cancel), color = MaterialTheme.colorScheme.error) }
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
                        TeamAvatar(gateway, it?.metadata, 36.dp)
                    }
                }
                else -> LazyColumn(state = history) {
                    if (failed) item {
                        TextButton(onClick = { revision++ }) { Text(stringResource(R.string.worker_retry)) }
                    } else if (rows == null) item { CircularProgressIndicator() }
                    else if (rows.isNullOrEmpty() && contacts.isEmpty()) item {
                        Text(stringResource(R.string.team_no_collaboration))
                    }
                    items(if (failed) emptyList() else rows.orEmpty(), key = { "active:${it.id}" }) { row ->
                        Text(name(row.agentId), fontSize = 18.sp)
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
                            }) { Text(stringResource(R.string.team_untitled) + " · " + id, maxLines = 1) }
                        }
                        Row {
                            TextButton(enabled = !busy, onClick = { destination.contact = TeamContact(source.id, row.requestId, row.agentId) }) {
                                Text(stringResource(R.string.team_exchange), color = TalosColors.blue)
                            }
                            TextButton(enabled = !busy, onClick = { cancel = row }) { Text(stringResource(R.string.team_cancel), color = MaterialTheme.colorScheme.error) }
                        }
                        HorizontalDivider(color = TalosColors.line)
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
    gateway: Gateway, destination: TeamChatRoute, roster: List<TeamMember>, enabled: Boolean,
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
                    TeamAvatar(gateway, peer.metadata, 30.dp)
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

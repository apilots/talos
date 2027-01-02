package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.AccountTree
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import love.talos.sdk.*
import love.talos.ui.ProviderIcon
import love.talos.ui.TalosColors

@Composable
fun ChatScreen(
    title: String,
    computer: String,
    provider: String,
    snapshot: Snapshot?,
    draft: String,
    isNew: Boolean,
    loading: Boolean,
    sending: Boolean,
    stopping: Boolean,
    offline: Boolean,
    error: String?,
    onBack: () -> Unit,
    onDraft: (String) -> Unit,
    onSend: () -> Unit,
    onStop: () -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    pendingText: String? = null,
    canRetry: Boolean = true,
    attachments: List<Attachment> = emptyList(),
    uploadAttachment: suspend (String, ByteArray) -> Attachment = { _, _ -> error("No upload handler") },
    loadAttachment: suspend (Attachment) -> ByteArray = { error("No download handler") },
    resolveAttachment: suspend (String) -> Attachment = { error("No file handler") },
    computerFiles: (suspend (String?) -> AttachmentPage)? = null,
    sessionFiles: (suspend (SessionFileCategory, String?) -> SessionFilesPage)? = null,
    onAttach: (Attachment) -> Unit = {},
    onRemoveAttachment: (Attachment) -> Unit = {},
    onUploadBusy: (Boolean) -> Unit = {},
    submitting: Boolean = false,
    unconfirmedAction: PendingAction? = null,
    gateway: Gateway? = null,
    sessionId: String? = null,
    revision: Int = 0,
    projectId: String? = null,
    options: ProviderOptions? = null,
    gitPlacement: GitPlacement? = null,
    onOptions: (ProviderOptions) -> Unit = {},
    onPlacement: (GitPlacement?) -> Unit = {},
    mode: Mode? = null,
    onOpen: (SessionSummary?) -> Unit = {},
    onDeleted: () -> Unit = onBack,
    onOlder: (() -> Unit)? = null,
    loadingOlder: Boolean = false,
    olderFailed: Boolean = false,
    onMode: (Mode?) -> Unit = {},
    onFollowUp: (FollowUpRoute) -> Unit = {},
    onAnswer: (PendingAction, Answer) -> Unit = { _, _ -> },
    onWithdraw: ((Message) -> Unit)? = null,
    withdrawing: Set<String> = emptySet(),
    withdrawal: WithdrawalOutcome? = null,
    withdrawalFailed: Boolean = false,
    side: Boolean = false,
    sideInfo: SideChat? = null,
    inherited: ProviderSettings? = null,
    sides: SideControls? = null,
    appendAnswer: (() -> Unit)? = null,
    mainStatus: MainChatStatus? = null,
    onMainStatus: (() -> Unit)? = null,
) {
    var filesOpen by remember(gateway, sessionId, offline) { mutableStateOf(false) }
    if (filesOpen && !isNew && sessionFiles != null) {
        SessionFilesSheet(sessionFiles, loadAttachment, resolveAttachment) { filesOpen = false }
    }
    val active = snapshot?.activeTurnId != null
    val cancelling = stopping || snapshot?.cancelling == true
    val ready = !loading && !offline && !sending && !cancelling
    val activity = remember(sessionId, gateway) {
        if (sessionId != null && gateway != null) SessionActivity(gateway, sessionId, side) else null
    }
    activity?.Observe(provider, revision, active, !loading && !offline)
    val route = if (side && active) FollowUpRoute.QUEUE else activity?.policy?.route?.takeIf { active }?.let {
        if (mode != null || snapshot?.waitingForInput == true) FollowUpRoute.QUEUE else it
    }
    val problem = error ?: if (offline) stringResource(R.string.chat_offline, computer) else null
    val replyProgress = when {
        problem != null || cancelling || snapshot?.waitingForInput == true || snapshot?.pendingAction != null || snapshot?.compacting == true -> null
        active -> R.string.chat_awaiting_reply.takeIf { snapshot?.awaitingReply() == true }
        pendingText != null && sending -> R.string.chat_sending
        else -> null
    }
    val kind = if (isNew) options?.provider ?: provider else provider
    val latestKind by rememberUpdatedState(kind)
    val latestSubmitted by rememberUpdatedState(sending || submitting || pendingText != null || sessionId != null)
    LaunchedEffect(gateway, sessionId, projectId, kind, offline, side) {
        if (!side && isNew && projectId == null && !offline && gateway != null && kind != "kernel") {
            runCatching { gateway.providerCatalog(kind, refresh = false, prewarm = "draft") }
        }
    }
    DisposableEffect(gateway, sessionId, projectId, side) {
        onDispose {
            if (!side && isNew && projectId == null && gateway != null && !latestSubmitted && latestKind != "kernel") {
                kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.IO).launch {
                    gateway.leaveDraftPrewarm()
                }
            }
        }
    }
    val awaitingCatalog = !side && isNew && options != null && options.defaultInput == null
    val inputKinds = options?.model?.input ?: options?.defaultInput
    val incompatible = (isNew || side) && inputKinds != null && attachments.any {
        (if (it.isImage) "image" else "file") !in inputKinds
    }
    val writable = ready && problem == null && !active && pendingText == null
    var models by remember(gateway, sessionId) { mutableStateOf(false) }
    var git by remember(gateway, sessionId) { mutableStateOf(false) }
    if (gateway != null && models) {
        ProviderSheet(
            gateway, computer, sessionId.takeUnless { side }, kind, options, !writable, onOptions,
            { models = false }, projectId = projectId, side = side, sideInfo = sideInfo, inherited = inherited,
        )
    }
    if (gateway != null && sessionId != null && git) {
        GitPanel(gateway, sessionId, writable) { git = false }
    }
    val commands = gateway?.let {
        CommandsContext(it, sessionId, kind, snapshot, !side && writable && !isNew && snapshot != null, onRetry,
            if (ready && !offline) ({ models = true }) else null, projectId, sides, side)
    }
    val actions = if (!side && gateway != null && sessionId != null && !offline) {
        rememberSessionActions(gateway, sessionId, projectId, computer, writable && !submitting, revision, onOpen, onDeleted)
    } else null
    val displayTitle = title.takeUnless { isNew || it.isBlank() || it == "Untitled Session" }
        ?: snapshot?.messages?.firstOrNull { it.isUser }?.text?.trim()?.takeIf { it.isNotEmpty() }
        ?: stringResource(R.string.chat_new)

    // ModalBottomSheet already applies system and keyboard insets.
    val container = modifier.fillMaxSize().background(TalosColors.base)
    Column(if (side) container else container.safeDrawingPadding()) {
        if (side) SideHeader(appendAnswer.takeIf { writable }, onBack)
        else ChatHeader(actions?.title?.takeIf { it.isNotBlank() } ?: displayTitle, computer, !offline && !loading && error == null, onBack, activity, actions,
            if (isNew || offline || sessionFiles == null) null else ({ filesOpen = true }),
            if (projectId != null && sessionId != null && gateway != null) ({ git = true }) else null)
        Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.Center) {
            when {
                !snapshot?.messages.isNullOrEmpty() || pendingText != null || snapshot?.olderCursor != null || replyProgress != null ->
                    Transcript(snapshot?.messages.orEmpty(), provider, pendingText, sending, loadAttachment, resolveAttachment,
                        replyProgress = replyProgress, actions = actions, side = side, onOlder = onOlder.takeIf { snapshot?.olderCursor != null && !offline },
                        loadingOlder = loadingOlder, olderFailed = olderFailed,
                        withdrawing = withdrawing, onWithdraw = onWithdraw.takeUnless { offline || error != null })
                isNew && !side -> Welcome(kind)
                snapshot != null && !active && !loading ->
                    Text(stringResource(R.string.chat_empty), color = TalosColors.muted)
            }
        }
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 15.dp, vertical = 6.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (!side && projectId != null && sessionId != null && gateway != null) {
                GitNotice(gateway, sessionId, ready && problem == null)
            }
            if (!loading && problem == null && (cancelling || (active && snapshot?.waitingForInput != true))) {
                FilledTonalButton(
                    onClick = onStop,
                    enabled = ready,
                    colors = ButtonDefaults.filledTonalButtonColors(
                        containerColor = TalosColors.light,
                        contentColor = TalosColors.dim,
                    ),
                ) {
                    Icon(Icons.Filled.Stop, null, Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text(stringResource(if (cancelling) R.string.chat_stopping else R.string.chat_stop))
                }
            }
            activity?.ActivityBar(computer, provider, snapshot, ready && problem == null && !submitting && pendingText == null, onRetry, loadAttachment, resolveAttachment, sides)
            when {
                loading -> ProgressLabel(stringResource(R.string.chat_loading))
                problem != null -> Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(problem, Modifier.weight(1f).status(), color = TalosColors.dim, fontSize = 14.sp)
                    if (canRetry) {
                        TextButton(onClick = onRetry, enabled = !sending && !stopping) {
                            Text(stringResource(R.string.chat_retry))
                        }
                    }
                }
                snapshot?.waitingForInput == true && !cancelling && snapshot.pendingAction != null ->
                    ApprovalCard(checkNotNull(snapshot.pendingAction), submitting, unconfirmedAction != null, onAnswer)
                snapshot?.waitingForInput == true && !cancelling ->
                    Text(stringResource(R.string.chat_waiting), Modifier.status(), color = TalosColors.gold)
            }
            val feedback = when (withdrawal) {
                WithdrawalOutcome.WITHDRAWN, WithdrawalOutcome.ALREADY_WITHDRAWN -> R.string.steer_withdrawn
                WithdrawalOutcome.ALREADY_DELIVERED -> R.string.steer_delivered
                WithdrawalOutcome.TURN_ENDED -> R.string.steer_ended
                null -> if (withdrawalFailed) R.string.steer_failed else null
            }
            if (feedback != null) Text(stringResource(feedback), Modifier.status(), color = TalosColors.dim, fontSize = 13.sp)
            if (!models && (awaitingCatalog || incompatible)) {
                TextButton(onClick = { models = true }, enabled = writable) {
                    Text(stringResource(if (awaitingCatalog) R.string.provider_recheck else R.string.provider_input))
                }
            }
            val sideCommand = sideQuestion(draft) != null
            if (sideCommand && sides?.enabled != true) {
                Text(stringResource(R.string.side_unavailable), Modifier.status(), color = TalosColors.muted, fontSize = 13.sp)
            }
            if (side && mainStatus != null && onMainStatus != null) MainStatusPill(mainStatus, onMainStatus)
            ChatComposer(
                draft = draft,
                provider = kind,
                commands = commands,
                options = options,
                modelId = sideInfo?.model ?: inherited?.selected?.id ?: actions?.modelId,
                permission = sideInfo?.permission ?: inherited?.effectivePermission ?: actions?.permission,
                allowModes = !side,
                focusOnOpen = side && isNew && !loading && !sending && pendingText == null,
                gitPlacement = gitPlacement,
                onPlacement = onPlacement,
                sending = sending,
                hasPendingMessage = pendingText != null,
                replyProgress = replyProgress,
                canSend = if (sideCommand) sides?.enabled == true else ready && snapshot?.compacting != true && !awaitingCatalog && !incompatible && problem == null && (!active || route != null) && (isNew || snapshot != null) && pendingText == null,
                onDraft = onDraft,
                onSend = if (route == null) onSend else ({ onFollowUp(route) }),
                mode = mode, onMode = onMode, route = route, modes = activity?.modes,
                attachments = attachments,
                uploadAttachment = uploadAttachment,
                loadAttachment = loadAttachment,
                resolveAttachment = resolveAttachment,
                computerFiles = computerFiles,
                onAttach = onAttach,
                onRemoveAttachment = onRemoveAttachment,
                onUploadBusy = onUploadBusy,
            )
        }
    }
}

internal fun Modifier.status() = semantics { liveRegion = LiveRegionMode.Polite }

@Composable
private fun ChatHeader(title: String, computer: String, online: Boolean, onBack: () -> Unit, activity: SessionActivity?, actions: SessionActions?,
                       onFiles: (() -> Unit)?, onGit: (() -> Unit)?) {
    Box(
        Modifier.fillMaxWidth().padding(horizontal = 15.dp).heightIn(min = 65.dp).padding(bottom = 5.dp),
        contentAlignment = Alignment.Center,
    ) {
        IconButton(onClick = onBack, modifier = Modifier.align(Alignment.CenterStart)) {
            Box(Modifier.size(44.dp).background(TalosColors.light, CircleShape), contentAlignment = Alignment.Center) {
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowLeft, stringResource(R.string.chat_back),
                    Modifier.size(28.dp), tint = TalosColors.ink)
            }
        }
        if (actions != null || onFiles != null || onGit != null || activity != null) {
            var menu by remember { mutableStateOf(false) }
            Box(Modifier.align(Alignment.CenterEnd)) {
                IconButton(onClick = { menu = true }) {
                    Box(Modifier.size(44.dp).background(TalosColors.light, CircleShape), contentAlignment = Alignment.Center) {
                        Icon(Icons.Default.MoreHoriz, stringResource(R.string.chat_more), tint = TalosColors.ink)
                    }
                }
                DropdownMenu(menu, onDismissRequest = { menu = false }) {
                    actions?.Menu { menu = false }
                    if (activity != null) {
                        for (panel in listOf(Panel.CHILDREN, Panel.SWARM)) {
                            DropdownMenuItem(
                                text = { Text(if (panel == Panel.CHILDREN) stringResource(R.string.chat_children) else "Swarm") },
                                leadingIcon = { ActivityIcon(panel, Modifier.size(22.dp)) },
                                onClick = { menu = false; activity.select(panel) },
                            )
                        }
                    }
                    if (onGit != null) DropdownMenuItem(
                        text = { Text(stringResource(R.string.git_worktree)) },
                        leadingIcon = { Icon(Icons.Default.AccountTree, null) },
                        onClick = { menu = false; onGit() },
                    )
                    if (onFiles != null) DropdownMenuItem(
                        text = { Text(stringResource(R.string.session_files_title)) },
                        leadingIcon = { Icon(Icons.Default.Folder, null) },
                        onClick = { menu = false; onFiles() },
                    )
                }
            }
        }
        Column(
            Modifier.padding(horizontal = 56.dp).semantics(mergeDescendants = true) { heading() },
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(title, color = TalosColors.ink, fontSize = 17.sp, fontWeight = FontWeight.SemiBold,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                if (online) Spacer(Modifier.size(6.dp).background(TalosColors.green, CircleShape))
                Text(computer, color = TalosColors.muted, fontSize = 12.sp, lineHeight = 16.sp,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
private fun Welcome(provider: String) {
    Column(
        Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(bottom = 40.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ProviderIcon(provider, 67.dp)
        Text(stringResource(R.string.chat_welcome), color = TalosColors.ink, textAlign = TextAlign.Center,
            fontSize = 20.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.45).sp)
    }
}

@Composable
internal fun ProgressLabel(label: String) {
    Row(Modifier.status(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        CircularProgressIndicator(Modifier.size(14.dp), color = TalosColors.dim, strokeWidth = 2.dp)
        Text(label, color = TalosColors.dim, fontSize = 13.sp)
    }
}

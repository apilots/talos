package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Group
import androidx.compose.material.icons.outlined.VerifiedUser
import androidx.compose.material.icons.outlined.GppMaybe
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import love.talos.ui.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.Attachment
import love.talos.sdk.Mode
import love.talos.sdk.ProviderOptions
import love.talos.sdk.GitPlacement
import love.talos.sdk.ModeSnapshot
import love.talos.sdk.FollowUpRoute
import love.talos.sdk.AttachmentPage
import love.talos.ui.ProviderIcon
import love.talos.ui.TalosColors

internal fun providerName(provider: String) = when (provider) {
    "kernel" -> "Talos"
    "codex" -> "Codex"
    "claude" -> "Claude Code"
    "antigravity" -> "Antigravity"
    "pi" -> "Pi"
    else -> provider
}

@Composable
internal fun ChatComposer(
    draft: String,
    provider: String,
    sending: Boolean,
    hasPendingMessage: Boolean,
    canSend: Boolean,
    onDraft: (String) -> Unit,
    onSend: () -> Unit,
    attachments: List<Attachment>,
    uploadAttachment: suspend (String, ByteArray) -> Attachment,
    loadAttachment: suspend (Attachment) -> ByteArray,
    resolveAttachment: suspend (String) -> Attachment,
    onAttach: (Attachment) -> Unit,
    onRemoveAttachment: (Attachment) -> Unit,
    computerFiles: (suspend (String?) -> AttachmentPage)?,
    onUploadBusy: (Boolean) -> Unit,
    recipient: String? = null,
    onPeers: (() -> Unit)? = null,
    replyProgress: Int? = null,
    onStop: (() -> Unit)? = null,
    stopping: Boolean = false,
    mode: Mode? = null,
    allowModes: Boolean = true,
    focusOnOpen: Boolean = false,
    modelId: String? = null,
    permission: String? = null,
    onMode: (Mode?) -> Unit = {},
    route: FollowUpRoute? = null,
    modes: ModeSnapshot? = null,
    commands: CommandsContext? = null,
    options: ProviderOptions? = null,
    gitPlacement: GitPlacement? = null,
    onPlacement: (GitPlacement?) -> Unit = {},
) {
    // Keep selection and IME composition local. Only the owner restores the scoped draft.
    var input by remember { mutableStateOf(TextFieldValue()) }
    val value = if (draft == input.text) input else TextFieldValue(draft, TextRange(draft.length))
    val command = rememberCommands(commands, value, !sending && !hasPendingMessage, modes, onMode) {
        input = it
        onDraft(it.text)
    }
    val editable = !sending && !hasPendingMessage && !command.busy
    val uploads = remember { UploadQueue() }
    val hasContent = draft.isNotBlank() || (mode == null && attachments.isNotEmpty())
    val enabled = editable && canSend && !uploads.busy && hasContent && value.composition == null
    val shape = RoundedCornerShape(26.dp)
    val focus = remember { FocusRequester() }
    LaunchedEffect(focusOnOpen) {
        if (focusOnOpen && editable) focus.requestFocus()
    }
    val hint = when {
        replyProgress != null && (recipient != null || route == null) -> stringResource(replyProgress)
        recipient != null -> stringResource(R.string.chat_recipient, recipient)
        mode == Mode.GOAL -> stringResource(R.string.goal_hint)
        mode == Mode.LOOP -> stringResource(R.string.loop_hint)
        route == FollowUpRoute.QUEUE -> stringResource(R.string.chat_queue_hint)
        route == FollowUpRoute.STEER -> stringResource(R.string.chat_steer_hint)
        else -> stringResource(R.string.chat_recipient, providerName(provider))
    }
    Column(Modifier.fillMaxWidth()) { CommandsPanel(command) }
    Column(
        Modifier.fillMaxWidth().background(TalosColors.panel, shape).border(1.dp, TalosColors.line, shape)
            .padding(start = 16.dp, end = 8.dp, top = 10.dp, bottom = 6.dp),
    ) {
        StagedAttachments(attachments, editable, uploads, loadAttachment, resolveAttachment, onRemoveAttachment)
        BasicTextField(
            value = value,
            onValueChange = {
                input = it
                if (draft != it.text) onDraft(it.text)
            },
            modifier = Modifier.fillMaxWidth().focusRequester(focus).padding(end = 8.dp).semantics { contentDescription = hint },
            enabled = editable,
            maxLines = 5,
            textStyle = TextStyle(color = TalosColors.ink, fontSize = 17.sp, lineHeight = 23.sp),
            cursorBrush = SolidColor(TalosColors.blue),
            decorationBox = { field ->
                Box(Modifier.heightIn(min = 48.dp).padding(top = 5.dp, bottom = 5.dp)) {
                    if (draft.isEmpty()) Text(hint, color = TalosColors.muted, fontSize = 17.sp, lineHeight = 23.sp)
                    field()
                }
            },
        )
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            AttachmentPicker(uploads, editable, uploadAttachment, onAttach, computerFiles, onUploadBusy, modes, onMode,
                if (commands != null && value.composition == null) ({ command.feedback.plugins = true }) else null, allowModes)
            val label = options?.modelName ?: modelId?.takeIf(String::isNotEmpty) ?: providerName(provider)
            val description = stringResource(R.string.chat_provider, label)
            val open = commands?.onModel
            Row(Modifier.weight(1f).heightIn(min = 44.dp)
                .clickable(enabled = editable && open != null) { open?.invoke() }
                .semantics { contentDescription = description },
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                ProviderIcon(provider, 17.dp)
                Text(label, Modifier.weight(1f, fill = false),
                    fontSize = 15.sp, color = TalosColors.dim, fontWeight = FontWeight.Medium,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (open != null) Icon(Icons.Default.KeyboardArrowDown, null, Modifier.size(16.dp))
            }
            if (commands != null && !commands.side && commands.sessionId == null && commands.projectId != null) {
                GitComposer(commands.gateway, commands.projectId, gitPlacement, editable, onPlacement)
            }
            if (mode != null) {
                IconButton(enabled = editable, onClick = { onMode(null) },
                    modifier = Modifier.semantics { contentDescription = "× " + mode.name }) {
                    ActivityIcon(if (mode == Mode.GOAL) Panel.GOAL else Panel.LOOP, Modifier.size(22.dp))
                }
            }
            if (onPeers != null) {
                IconButton(onClick = onPeers, enabled = !sending) {
                    Icon(Icons.Outlined.Group, stringResource(R.string.team_peers), Modifier.size(21.dp), tint = TalosColors.dim)
                }
            } else if (open != null && recipient == null) {
                val access = options?.permission ?: permission
                val full = access == "fullAccess"
                val description = stringResource(access?.let(::permissionLabel) ?: R.string.provider_access)
                val tint = if (full) TalosColors.gold else TalosColors.dim
                Row(Modifier.heightIn(min = 48.dp).widthIn(min = 44.dp)
                    .clickable(enabled = editable, onClick = open),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.Center) {
                    Icon(if (full) Icons.Outlined.GppMaybe else Icons.Outlined.VerifiedUser, description,
                        Modifier.size(19.dp), tint = tint)
                    if (full && mode == null && commands.projectId == null &&
                        androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp >= 380 &&
                        androidx.compose.ui.platform.LocalDensity.current.fontScale <= 1.1f) {
                        Text(description, Modifier.padding(start = 4.dp), color = tint, fontSize = 13.sp)
                    }
                }
            }
            val showStop = onStop != null && !enabled && !sending && value.composition == null
            val action = stringResource(when {
                showStop -> if (stopping) R.string.chat_stopping else R.string.chat_stop
                sending -> R.string.chat_sending
                else -> R.string.chat_send
            })
            IconButton(
                onClick = { if (showStop) onStop?.invoke() else if (!command.submit()) onSend() },
                enabled = if (showStop) !stopping else enabled,
                modifier = Modifier.semantics { contentDescription = action },
            ) {
                if (showStop) {
                    Box(Modifier.size(38.dp).background(TalosColors.blue, CircleShape), contentAlignment = Alignment.Center) {
                        if (stopping) CircularProgressIndicator(Modifier.size(18.dp), color = TalosColors.base, strokeWidth = 2.dp)
                        else Spacer(Modifier.size(14.dp).background(TalosColors.base, RoundedCornerShape(3.dp)))
                    }
                } else if (sending) {
                    CircularProgressIndicator(Modifier.size(22.dp), color = TalosColors.ink, strokeWidth = 2.dp)
                } else {
                    Icon(
                        Icons.Filled.ArrowUpward,
                        null,
                        Modifier.size(38.dp).background(if (enabled) TalosColors.ink else TalosColors.raised, CircleShape)
                            .padding(8.dp),
                        tint = if (enabled) TalosColors.base else TalosColors.muted,
                    )
                }
            }
        }
    }
}

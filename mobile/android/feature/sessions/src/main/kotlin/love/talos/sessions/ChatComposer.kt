package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.stringResource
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
    running: Boolean,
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
) {
    // Keep selection and IME composition local. Only the owner restores the scoped draft.
    var input by remember { mutableStateOf(TextFieldValue()) }
    val value = if (draft == input.text) input else TextFieldValue(draft, TextRange(draft.length))
    val editable = !sending && !hasPendingMessage
    val uploads = remember { UploadQueue() }
    val enabled = canSend && !uploads.busy && (draft.isNotBlank() || attachments.isNotEmpty()) && value.composition == null
    val shape = RoundedCornerShape(26.dp)
    val hint = stringResource(R.string.chat_message)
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
            modifier = Modifier.fillMaxWidth().padding(end = 8.dp).semantics { contentDescription = hint },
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
            AttachmentPicker(uploads, editable, uploadAttachment, onAttach, computerFiles, onUploadBusy)
            val label = providerName(provider)
            val description = stringResource(R.string.chat_provider, label)
            ProviderIcon(provider, 17.dp)
            Text(label, Modifier.weight(1f).semantics { contentDescription = description },
                fontSize = 15.sp, color = TalosColors.dim, fontWeight = FontWeight.Medium,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (running) ProgressLabel(stringResource(R.string.chat_running))
            val action = stringResource(if (sending) R.string.chat_sending else R.string.chat_send)
            IconButton(
                onClick = onSend,
                enabled = enabled,
                modifier = Modifier.semantics { contentDescription = action },
            ) {
                if (sending) {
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

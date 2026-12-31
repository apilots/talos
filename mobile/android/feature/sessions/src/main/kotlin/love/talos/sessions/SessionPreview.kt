package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import kotlinx.coroutines.ensureActive
import love.talos.sdk.*
import love.talos.ui.TalosColors
import love.talos.ui.stringResource

/** Read a single page without opening a conversation, attaching SSE or touching the draft. */
@Composable
fun SessionPreview(
    gateway: Gateway,
    session: SessionSummary,
    computer: String,
    refresh: () -> Unit,
    editable: Boolean = true,
    dismiss: () -> Unit,
) = key(gateway, session.id, session.projectId) {
    var messages by remember { mutableStateOf<List<Message>?>(null) }
    var failed by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        try {
            val page = gateway.snapshot(session.id)
            ensureActive()
            messages = page.messages.asReversed().asSequence()
                .filter { !it.isNotice && (it.text.isNotBlank() || it.attachments.isNotEmpty()) }
                .take(3).toList().asReversed()
        } catch (_: TalosException) {
            ensureActive()
            failed = true
        }
    }
    val actions = rememberSessionActions(gateway, session.id, session.projectId, computer,
        enabled = editable, revision = 0, onOpen = {}, onDeleted = {},
        onChanged = { refresh(); dismiss() })
    if (!actions.showingDialog) Dialog(onDismissRequest = dismiss) {
        Column(Modifier.widthIn(max = 318.dp).verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(14.dp)) {
            Surface(color = TalosColors.base, shape = RoundedCornerShape(22.dp)) {
                Box(Modifier.fillMaxWidth().heightIn(min = 154.dp, max = 300.dp).padding(16.dp),
                    contentAlignment = Alignment.Center) {
                    val recent = messages
                    when {
                        failed -> Text(stringResource(R.string.session_preview_error), color = TalosColors.muted)
                        recent == null -> CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                        recent.isEmpty() -> Text(stringResource(R.string.chat_empty), color = TalosColors.muted)
                        else -> PreviewMessages(recent)
                    }
                }
            }
            Surface(Modifier.widthIn(max = 248.dp), color = TalosColors.panel, shape = RoundedCornerShape(24.dp)) {
                Column(Modifier.padding(vertical = 6.dp)) {
                    Text(actions.title ?: session.title, Modifier.padding(horizontal = 16.dp, vertical = 6.dp),
                        color = TalosColors.muted, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    actions.QuickActions(close = {}, copied = dismiss)
                }
            }
        }
    }
}

@Composable
private fun PreviewMessages(messages: List<Message>) {
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState(), reverseScrolling = true),
        verticalArrangement = Arrangement.spacedBy(16.dp)) {
        for (message in messages) {
            val text = message.text.ifBlank { message.attachments.joinToString { it.filename } }
            val excerpt = if (text.length > 500) "…" + text.takeLast(500) else text
            when {
                message.isSubagentReport -> SubagentReport(excerpt)
                message.isUser -> UserBubble(excerpt)
                else -> AssistantMarkdown(excerpt)
            }
        }
    }
}

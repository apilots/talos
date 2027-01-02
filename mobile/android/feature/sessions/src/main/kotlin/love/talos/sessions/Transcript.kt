package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.border
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDownward
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import love.talos.sdk.Attachment
import love.talos.sdk.Message
import love.talos.sdk.Outcome
import love.talos.ui.ProviderIcon
import love.talos.ui.TalosColors

@Composable
internal fun Transcript(
    messages: List<Message>,
    provider: String,
    pendingText: String?,
    sending: Boolean,
    loadAttachment: suspend (Attachment) -> ByteArray,
    resolveAttachment: suspend (String) -> Attachment,
    actions: SessionActions? = null,
    onOlder: (() -> Unit)? = null,
    loadingOlder: Boolean = false,
    olderFailed: Boolean = false,
    team: TeamTranscript? = null,
    replyProgress: Int? = null,
    pendingFiles: List<Attachment> = emptyList(),
    withdrawing: Set<String> = emptySet(),
    onWithdraw: ((Message) -> Unit)? = null,
    side: Boolean = false,
) {
    // Negative indices address team status, links and files, including turns without messages.
    val order: List<Int>? = remember(messages, team?.turns, team?.links) {
        if (team == null || team.links.isEmpty()) null else {
            val groups = messages.indices.groupBy { messages[it].turnId }
            val links = team.links.indices.associateBy { team.links[it].turn }
            buildList<Int> {
                for (turn in team.turns + groups.keys + links.keys) {
                    val link = links[turn]
                    val failed = link != null && team.links[link].failure != null
                    for (index in groups[turn].orEmpty()) {
                        val row = messages[index]
                        val activity = row.activity
                        // Replace only the empty failure placeholder. Preserve any visible steps.
                        if (failed && row.text.isEmpty() && activity?.outcome == Outcome.FAILED && activity.items.isEmpty()) continue
                        add(index)
                    }
                    link?.let { add(it.inv()) }
                }
            }
        }
    }
    fun position(index: Int) = if (order == null) messages.lastIndex - index else order[order.lastIndex - index]
    // Reopening a chat always starts at the newest message. Only a local submission
    // can interrupt reading older messages while the stream is active.
    val state = remember { LazyListState() }
    LaunchedEffect(pendingText != null) {
        if (pendingText != null) state.scrollToItem(0)
    }
    val scope = rememberCoroutineScope()
    Box(Modifier.fillMaxSize()) {
        // The bottom inset is a stable anchor while streaming. Earlier rows keep their own keys
        // when the reader scrolls back and new messages arrive.
        LazyColumn(
            state = state,
            modifier = Modifier.fillMaxSize(),
            reverseLayout = true,
            verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.Top),
            contentPadding = PaddingValues(start = 20.dp, top = 16.dp, end = 20.dp),
        ) {
            item(key = "bottom") { Spacer(Modifier.height(4.dp)) }
            if (replyProgress != null) item(key = "reply-progress") {
                ProgressLabel(stringResource(replyProgress))
            }
            if (pendingText != null) {
                item(key = "pending") {
                    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End) {
                        MessageAttachments(pendingFiles, loadAttachment, resolveAttachment)
                        if (pendingText.isNotEmpty()) UserBubble(pendingText)
                        if (replyProgress == null) Text(stringResource(if (sending) R.string.chat_sending else R.string.chat_pending),
                            Modifier.status(), color = TalosColors.muted, fontSize = 13.sp)
                    }
                }
            }
            items(order?.size ?: messages.size, key = { index ->
                val row = position(index)
                if (row < 0) "team:${checkNotNull(team).links[row.inv()].turn}"
                else messages[row].let { it.activity?.anchor ?: "message:${it.id}" }
            }) { index ->
                val row = position(index)
                if (row < 0) {
                    val chat = checkNotNull(team)
                    val links = chat.links[row.inv()]
                    Column {
                        links.failure?.let { TeamTurnStatus(it, chat.editQuestion(links.turn)) }
                        links.contacts.forEach { TeamContactLink(it, chat.members, chat.open) }
                        MessageAttachments(links.files, loadAttachment, resolveAttachment)
                    }
                    return@items
                }
                val message = messages[row]
                if (message.isSubagentReport) {
                    SubagentReport(message.text)
                } else if (message.isUser) {
                    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End,
                        verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        if (message.steering != null) SteeringIndicator(message, message.id in withdrawing, onWithdraw)
                        MessageAttachments(message.attachments, loadAttachment, resolveAttachment)
                        if (message.text.isNotEmpty()) UserBubble(message.text)
                    }
                } else if (message.isNotice) {
                    Text(message.text, color = TalosColors.muted, fontSize = 13.sp)
                } else {
                    val previous = messages.subList(0, row).lastOrNull { !it.isNotice }
                    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                        if (previous == null || previous.isUser || previous.isSubagentReport || previous.turnId != message.turnId) {
                            Row(verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(7.dp)) {
                                if (team != null) team.Author() else {
                                    ProviderIcon(provider, 24.dp)
                                    Text(providerName(provider), color = TalosColors.ink,
                                        fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                                }
                            }
                        }
                        message.activity?.let { activity ->
                            ExecutionView(activity, teamFailure = team != null && activity.outcome == Outcome.FAILED) { files ->
                                MessageAttachments(files, loadAttachment, resolveAttachment)
                            }
                        }
                        if (message.text.isNotEmpty()) AssistantMarkdown(message.text)
                        message.reply?.let {
                            ReplyFooter(message.text, it, actions?.forkAction(message.turnId), compact = side)
                        }
                    }
                }
            }
            if (onOlder != null) item(key = "older") {
                Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                    if (loadingOlder) ProgressLabel(stringResource(R.string.chat_loading))
                    else TextButton(onClick = onOlder) {
                        Text(stringResource(if (olderFailed) R.string.worker_retry else R.string.worker_earlier),
                            color = TalosColors.blue)
                    }
                }
            }
        }
        if (state.canScrollBackward) {
            IconButton(onClick = { scope.launch { state.scrollToItem(0) } },
                modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 4.dp)) {
                Icon(Icons.Filled.ArrowDownward, stringResource(R.string.chat_latest),
                    Modifier.size(36.dp).background(TalosColors.panel, CircleShape)
                        .border(1.dp, TalosColors.line, CircleShape).padding(8.dp), tint = TalosColors.ink)
            }
        }
    }
}

@Composable
internal fun SubagentReport(text: String) {
    Column(Modifier.fillMaxWidth().padding(end = 28.dp)
        .background(TalosColors.light, RoundedCornerShape(14.dp)).padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            SubagentIcon(Modifier.size(18.dp))
            Text(stringResource(R.string.worker_report), color = TalosColors.ink,
                fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
        }
        // Render the original untrusted body literally, without links or assistant actions.
        Text(text, color = TalosColors.dim, fontSize = 14.sp, lineHeight = 21.sp)
    }
}

@Composable
internal fun UserBubble(text: String) {
    val user = stringResource(R.string.chat_user)
    Box(Modifier.fillMaxWidth().padding(start = 44.dp), contentAlignment = Alignment.CenterEnd) {
        SelectionContainer {
            Text(
                text,
                Modifier.background(TalosColors.bubble, RoundedCornerShape(20.dp, 20.dp, 7.dp, 20.dp))
                    .padding(horizontal = 16.dp, vertical = 12.dp).semantics { stateDescription = user },
                color = TalosColors.bubbleText,
                fontSize = 16.sp,
                lineHeight = 25.sp,
            )
        }
    }
}

package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDownward
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import love.talos.sdk.Attachment
import love.talos.sdk.Message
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
) {
    val state = rememberLazyListState()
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
            if (pendingText != null) {
                item(key = "pending") {
                    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End) {
                        if (pendingText.isNotEmpty()) UserBubble(pendingText)
                        Text(stringResource(if (sending) R.string.chat_sending else R.string.chat_pending),
                            Modifier.status(), color = TalosColors.muted, fontSize = 13.sp)
                    }
                }
            }
            itemsIndexed(messages.asReversed(), key = { _, message -> message.activity?.anchor ?: "message:${message.id}" }) { index, message ->
                if (message.isUser) {
                    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End,
                        verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        MessageAttachments(message.attachments, loadAttachment, resolveAttachment)
                        if (message.text.isNotEmpty()) UserBubble(message.text)
                    }
                } else if (message.isNotice) {
                    Text(message.text, color = TalosColors.muted, fontSize = 13.sp)
                } else {
                    val previous = messages.subList(0, messages.lastIndex - index).lastOrNull { !it.isNotice }
                    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                        if (previous == null || previous.isUser || previous.turnId != message.turnId) {
                            Row(verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(7.dp)) {
                                ProviderIcon(provider, 24.dp)
                                Text(providerName(provider), color = TalosColors.ink,
                                    fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                            }
                        }
                        message.activity?.let { activity ->
                            ExecutionView(activity) { files -> MessageAttachments(files, loadAttachment, resolveAttachment) }
                        }
                        if (message.text.isNotEmpty()) AssistantMarkdown(message.text)
                        message.reply?.let { ReplyFooter(message.text, it) }
                    }
                }
            }
        }
        if (state.canScrollBackward) {
            IconButton(onClick = { scope.launch { state.scrollToItem(0) } },
                modifier = Modifier.align(Alignment.BottomCenter).background(TalosColors.light, CircleShape)) {
                Icon(Icons.Filled.ArrowDownward, stringResource(R.string.chat_latest), tint = TalosColors.ink)
            }
        }
    }
}

@Composable
private fun UserBubble(text: String) {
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

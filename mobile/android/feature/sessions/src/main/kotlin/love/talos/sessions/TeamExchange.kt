package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.unit.dp
import love.talos.sdk.TeamMember
import love.talos.sdk.TeamMessage
import love.talos.ui.TalosColors
import java.text.DateFormat
import java.util.Date

@Composable
internal fun TeamExchange(
    source: TeamMember, peer: TeamMember?, contact: TeamContact, messages: List<TeamMessage>,
    openPeer: (TeamMember) -> Unit, avatar: @Composable (TeamMember?) -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        LazyColumn(Modifier.weight(1f).fillMaxWidth(), contentPadding = PaddingValues(vertical = 12.dp)) {
            if (messages.isEmpty()) item { Text(stringResource(R.string.team_empty_exchange)) }
            else contact.time?.let { time ->
                item {
                    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                        Text(DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT)
                            .format(Date((time * 1000).toLong())), color = TalosColors.muted)
                    }
                }
            }
            itemsIndexed(messages) { index, message ->
                val right = message.sender == contact.peer
                val author = if (right) peer else source
                val start = messages.getOrNull(index - 1)?.sender != message.sender
                Row(Modifier.fillMaxWidth().padding(top = if (start) 16.dp else 5.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    @Composable
                    fun portrait() {
                        Box(Modifier.size(36.dp)) { if (start) avatar(author) }
                    }
                    if (!right) portrait()
                    Column(Modifier.weight(1f).padding(start = if (right) 32.dp else 0.dp,
                        end = if (right) 0.dp else 32.dp),
                        horizontalAlignment = if (right) Alignment.End else Alignment.Start) {
                        if (start) Text(author?.name ?: message.sender, color = TalosColors.dim,
                            style = MaterialTheme.typography.labelLarge, modifier = Modifier.padding(bottom = 4.dp))
                        Surface(shape = RoundedCornerShape(16.dp),
                            color = if (right) TalosColors.light else TalosColors.base) {
                            Box(Modifier.padding(12.dp)) { AssistantMarkdown(message.text) }
                        }
                    }
                    if (right) portrait()
                }
            }
        }
        if (peer?.conversationSessionId != null) {
            OutlinedButton(onClick = { openPeer(peer) }, modifier = Modifier.align(Alignment.CenterHorizontally)) {
                Text(stringResource(R.string.team_primary, peer.name))
            }
        }
    }
}

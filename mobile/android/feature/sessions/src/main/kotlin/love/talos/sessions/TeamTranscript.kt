package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import love.talos.sdk.*
import love.talos.ui.TalosColors
import java.text.DateFormat
import java.util.Date

internal data class TeamContact(val source: String, val request: String, val peer: String, val time: Double? = null, val handoff: Boolean = false) {
    val key get() = "receipt:${request.length}:$request:$peer"

    fun includes(message: TeamMessage) = source != peer &&
        ((message.sender == source && message.recipient == peer) ||
            (message.sender == peer && message.recipient == source))
}

internal data class TeamLinks(val turn: String, val contacts: List<TeamContact>, val files: List<Attachment>)

internal fun Snapshot.teamLinks(source: String): List<TeamLinks> {
    val seen = mutableSetOf<Pair<String, String>>()
    val files = mutableSetOf<String>()
    return teamReceipts.groupBy { it.turnId }.mapNotNull { (turn, receipts) ->
        val contacts = receipts.flatMap { receipt ->
            if (receipt.kind !in setOf("activity", "handoff") || receipt.requestId.isBlank()) return@flatMap emptyList()
            receipt.agentIds.mapNotNull { peer ->
                if (peer == source || peer.isBlank() || !seen.add(receipt.requestId to peer)) null
                else TeamContact(source, receipt.requestId, peer, receipt.occurredAt, receipt.kind == "handoff")
            }
        }
        val attachments = receipts.flatMap { it.fileIds }.filter { it.isNotBlank() && files.add(it) }.map { Attachment(it) }
        if (contacts.isEmpty() && attachments.isEmpty()) null else TeamLinks(turn, contacts, attachments)
    }
}

internal class TeamTranscript(
    val gateway: Gateway, val member: TeamMember, val members: List<TeamMember>,
    val turns: Set<String>, val links: List<TeamLinks>, val open: (TeamContact) -> Unit,
) {
    @Composable
    fun Author() {
        TeamAvatar(gateway, member.metadata, size = 26.dp)
        Text(member.name, color = TalosColors.ink, style = MaterialTheme.typography.titleSmall)
    }
}

@Composable
internal fun TeamContactLink(contact: TeamContact, members: List<TeamMember>, open: (TeamContact) -> Unit) {
    TextButton(onClick = { open(contact) }) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(members.find { it.id == contact.source }?.name ?: contact.source, Modifier.weight(1f, fill = false))
            Text(if (contact.handoff) "→" else "↔")
            Text(members.find { it.id == contact.peer }?.name ?: contact.peer, Modifier.weight(1f, fill = false))
            contact.time?.let {
                Text(DateFormat.getTimeInstance(DateFormat.SHORT).format(Date((it * 1000).toLong())), color = TalosColors.muted)
            }
            Text("›")
        }
    }
}

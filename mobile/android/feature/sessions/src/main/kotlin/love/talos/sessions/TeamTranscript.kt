package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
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

internal data class TeamLinks(
    val turn: String, val contacts: List<TeamContact>, val files: List<Attachment>, val failure: TurnFailureReason?,
)

// Admission and delivery can share a request, but each belongs to its own turn.
// Prefer the server message (including its metrics) over the notice fallback.
internal fun Snapshot.teamMessages(): List<Message> {
    if (teamReceipts.isEmpty()) return messages
    val byTurn = messages.groupBy { it.turnId }
    val receipts = teamReceipts.groupBy { it.turnId }
    return buildList {
        for (turn in completedTurnIds + byTurn.keys + receipts.keys) {
            val rows = byTurn[turn].orEmpty()
            addAll(rows)
            val published = rows.filter { !it.isUser && !it.isNotice && !it.isSubagentReport }
            val ids = rows.mapTo(mutableSetOf()) { it.id }
            for (receipt in receipts[turn].orEmpty()) {
                val text = receipt.text?.takeIf { it.isNotBlank() } ?: continue
                val id = Message.projectedId(turn, receipt.messageId ?: "receipt:${receipt.id}")
                if (receipt.kind == "failed" || !ids.add(id)) continue
                if (receipt.messageId == null && published.any { it.text == text }) continue
                add(Message(id, turn, false, text))
            }
        }
    }
}

internal fun Snapshot.teamLinks(source: String): List<TeamLinks> {
    val seen = mutableSetOf<Pair<String, String>>()
    val failures = messages.filter { it.activity?.outcome == Outcome.FAILED }.associateBy { it.turnId }
    val grouped = teamReceipts.groupBy { it.turnId }
    return (grouped.keys + failures.keys).mapNotNull { turn ->
        val receipts = grouped[turn].orEmpty()
        val failure = if (turn in completedTurnIds) teamFailure(
            failures[turn]?.activity, receipts.lastOrNull { it.kind == "failed" },
        ) else null
        val contacts = receipts.flatMap { receipt ->
            if (receipt.kind !in setOf("activity", "handoff") || receipt.requestId.isBlank()) return@flatMap emptyList()
            receipt.agentIds.mapNotNull { peer ->
                if (peer == source || peer.isBlank() || !seen.add(receipt.requestId to peer)) null
                else TeamContact(source, receipt.requestId, peer, receipt.occurredAt, receipt.kind == "handoff")
            }
        }
        val attachments = receipts.filter { it.kind != "failed" }.flatMap { it.fileIds }
            .filter { it.isNotBlank() }.distinct().map { Attachment(it) }
        if (contacts.isEmpty() && attachments.isEmpty() && failure == null) null
        else TeamLinks(turn, contacts, attachments, failure)
    }
}

internal class TeamTranscript(
    val gateway: Gateway, val member: TeamMember, val members: List<TeamMember>,
    val turns: Set<String>, val links: List<TeamLinks>, val editQuestion: (String) -> (() -> Unit)?,
    val open: (TeamContact) -> Unit,
) {
    @Composable
    fun Author() {
        TeamAvatar(gateway, member.metadata, size = 26.dp)
        Text(member.name, color = TalosColors.ink, style = MaterialTheme.typography.titleSmall)
    }
}

@Composable
internal fun TeamContactLink(contact: TeamContact, members: List<TeamMember>, open: (TeamContact) -> Unit) {
    TextButton(onClick = { open(contact) }, modifier = Modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = 4.dp),
        colors = ButtonDefaults.textButtonColors(contentColor = TalosColors.dim)) {
        ProvideTextStyle(MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(7.dp)) {
                Text(members.find { it.id == contact.source }?.name ?: contact.source, Modifier.weight(1f, fill = false),
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(if (contact.handoff) "→" else "↔")
                Text(members.find { it.id == contact.peer }?.name ?: contact.peer, Modifier.weight(1f, fill = false),
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                contact.time?.let {
                    Text(DateFormat.getTimeInstance(DateFormat.SHORT).format(Date((it * 1000).toLong())), maxLines = 1)
                }
                Text("›")
            }
        }
    }
}

package love.talos.sessions

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.*
import love.talos.ui.TalosColors
import love.talos.ui.stringResource

internal data class MemberPreview(
    val status: AgentStatus, val reply: String?, val description: String, val lastActivity: Long? = null,
)

internal fun TeamMember.previewDelayMillis(status: AgentStatus): Long? = when {
    !enabled || !available || conversationSessionId == null -> null
    status == AgentStatus.IDLE -> 32_000L
    else -> 8_000L
}

internal suspend fun Gateway.memberPreview(
    member: TeamMember, includeProfile: Boolean, previous: MemberPreview?,
): MemberPreview {
    var description = previous?.description ?: member.description
    if (includeProfile && previous?.lastActivity == null && description.isBlank()) {
        try {
            val profile = teamMember(member.id)
            if (profile.agentRef == member.agentRef && profile.teamId == member.teamId &&
                profile.definitionRevision == member.definitionRevision) description = profile.description
        } catch (_: TalosException) {
            // The Primary may be readable independently of the profile.
        }
    }
    val session = member.conversationSessionId
    val fallback = MemberPreview(AgentStatus.IDLE, null, description)
    return try {
        if (!member.enabled || !member.available || session == null) return fallback
        val activity = primaryLastActivity(member, session) ?: return fallback
        // A remote turn may start and finish entirely between two idle observations.
        if (!includeProfile || previous?.lastActivity != null && previous.status != AgentStatus.COLLABORATING) {
            val status = when (turnPreview(session)) {
                TurnPreview.WAITING -> AgentStatus.WAITING
                TurnPreview.CANCELLING -> AgentStatus.PAUSED
                TurnPreview.TOOL -> AgentStatus.WORKING
                TurnPreview.RUNNING -> AgentStatus.THINKING
                TurnPreview.IDLE -> AgentStatus.IDLE
            }
            if (!includeProfile) return fallback.copy(status = status)
            if (previous != null && (status != AgentStatus.IDLE ||
                    previous.status == AgentStatus.IDLE && previous.lastActivity == activity)) {
                return previous.copy(status = status)
            }
        }
        val state = snapshot(session).primaryState()
        val reply = state.teamMessages().lastOrNull {
            !it.isUser && !it.isNotice && !it.isSubagentReport && it.text.isNotBlank()
        }?.text?.take(200)
        fallback.copy(status = state.activityStatus().primaryStatus(state.teamReceipts.handoffs().isNotEmpty(), emptyList()),
            reply = reply, lastActivity = activity)
    } catch (error: TalosException) {
        if (error.reason == TalosException.Reason.NETWORK && previous != null) previous else fallback
    }
}

@Composable
internal fun TeamSummary(
    gateway: Gateway, team: AgentTeam, members: List<TeamMember>, previews: Map<TeamRef, MemberPreview>, enabled: Boolean, open: () -> Unit,
) {
    val waiting = members.any { it.avatarStatus(previews[it.agentRef]?.status ?: AgentStatus.IDLE) == AgentStatus.WAITING }
    val stacked = LocalConfiguration.current.let { it.screenWidthDp / it.fontScale < 340 }
    @Composable fun Faces() {
        Row(horizontalArrangement = Arrangement.spacedBy((-13).dp)) {
            members.take(4).forEach {
                TeamAvatar(gateway, it.metadata, 38.dp, it.avatarStatus(previews[it.agentRef]?.status ?: AgentStatus.IDLE))
            }
        }
    }
    Row(Modifier.fillMaxWidth().clickable(enabled = enabled, onClick = open).heightIn(min = 90.dp).padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(team.name, fontWeight = FontWeight.Medium, fontSize = 17.sp)
            val leader = members.firstOrNull { it.leader }?.let { stringResource(R.string.team_lead_name, it.name) }
            val count = if (members.size == 1) stringResource(R.string.team_one_member)
                else stringResource(R.string.team_count, members.size)
            Text(listOfNotNull(leader, count).joinToString(" · "), color = TalosColors.muted, fontSize = 13.sp)
            if (waiting) Text(stringResource(R.string.team_waiting), color = TalosColors.gold, fontSize = 13.sp)
            if (stacked) Faces()
        }
        if (!stacked) {
            Faces()
            Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, Modifier.size(17.dp), tint = TalosColors.muted)
        }
    }
}

@Composable
internal fun ActiveMembers(
    gateway: Gateway, members: List<TeamMember>, statuses: Map<String, AgentStatus>, open: () -> Unit,
) {
    if (statuses.isEmpty()) return
    val active = members.filter { it.id in statuses }
    if (active.isEmpty()) return
    androidx.compose.foundation.lazy.LazyRow(
        Modifier.fillMaxWidth(), contentPadding = PaddingValues(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        items(active.size, key = { active[it].id }) { index ->
            val member = active[index]
            val status = member.avatarStatus(team = statuses[member.id])
            Row(Modifier.clickable(onClick = open).heightIn(min = 48.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                TeamAvatar(gateway, member.metadata, 34.dp, status)
                Text(member.name, fontSize = 14.sp)
                Text(stringResource(status.label), color = TalosColors.muted, fontSize = 12.sp)
            }
        }
    }
}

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
    val waiting: Boolean, val reply: String?, val description: String, val hasProfile: Boolean,
)

internal suspend fun Gateway.memberPreview(member: TeamMember, includeProfile: Boolean): MemberPreview {
    var description = member.description
    if (includeProfile && description.isBlank()) {
        try {
            val profile = teamMember(member.id)
            if (profile.agentRef == member.agentRef && profile.teamId == member.teamId &&
                profile.definitionRevision == member.definitionRevision) description = profile.description
        } catch (_: TalosException) {
            // The Primary may be readable independently of the profile.
        }
    }
    val session = member.conversationSessionId
    val fallback = MemberPreview(false, null, description, includeProfile)
    return try {
        if (session == null || !verifyPrimary(member, session)) return fallback
        if (!includeProfile) return fallback.copy(waiting = waitingForInput(session))
        val state = snapshot(session)
        val reply = state.messages.lastOrNull {
            !it.isUser && !it.isNotice && !it.isSubagentReport && it.text.isNotBlank()
        }?.text?.take(200)
        fallback.copy(waiting = state.waitingForInput || state.pendingAction != null, reply = reply)
    } catch (_: TalosException) {
        fallback
    }
}

@Composable
internal fun TeamSummary(
    gateway: Gateway, team: AgentTeam, members: List<TeamMember>, waiting: Boolean, enabled: Boolean, open: () -> Unit,
) {
    val stacked = LocalConfiguration.current.let { it.screenWidthDp / it.fontScale < 340 }
    @Composable fun Faces() {
        Row(horizontalArrangement = Arrangement.spacedBy((-13).dp)) {
            members.take(4).forEach { TeamAvatar(gateway, it.metadata, 38.dp) }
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

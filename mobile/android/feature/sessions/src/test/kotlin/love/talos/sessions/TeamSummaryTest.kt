package love.talos.sessions

import love.talos.sdk.TeamMember
import love.talos.sdk.TeamRef
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TeamSummaryTest {
    @Test fun boundIdleMembersKeepPollingAtLowerFrequency() {
        val member = TeamMember(TeamRef("mac", "a"), "A", "ops", "leader", true, true, false, "kernel", 1, "primary")
        assertEquals(32_000L, member.previewDelayMillis(AgentStatus.IDLE))
        assertEquals(8_000L, member.previewDelayMillis(AgentStatus.WAITING))
        assertNull(member.copy(enabled = false).previewDelayMillis(AgentStatus.WAITING))
        assertNull(member.copy(available = false).previewDelayMillis(AgentStatus.WAITING))
        assertNull(member.copy(conversationSessionId = null).previewDelayMillis(AgentStatus.IDLE))
    }
}

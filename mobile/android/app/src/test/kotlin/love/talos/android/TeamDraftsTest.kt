package love.talos.android

import kotlinx.coroutines.test.runTest
import love.talos.sdk.*
import love.talos.sessions.TeamDrafts
import love.talos.storage.Draft
import org.junit.Assert.*
import org.junit.Test

class TeamDraftsTest {
    @Test fun pendingTeamDraftStaysBoundToItsAccountComputerMemberAndSession() = runTest {
        val vault = MemoryVault()
        val member = TeamMember(TeamRef("mac", "ada"), "Ada", "team", "leader", true, true, false,
            "kernel", 1, "primary")
        val drafts = TeamDrafts(vault, "user", "mac", backgroundScope)
        val pending = Draft("hello", "request", "primary", files = listOf(Attachment("file")))
        drafts.save(member, Draft("h"))
        assertTrue(drafts.save(member, pending).await())
        assertEquals(pending, TeamDrafts(vault, "user", "mac", backgroundScope).restore(member))
        assertEquals(Draft(), TeamDrafts(vault, "other", "mac", backgroundScope).restore(member))
        assertEquals(Draft(), drafts.restore(member.copy(conversationSessionId = "new")))
        assertEquals(Draft(), drafts.restore(member.copy(agentRef = TeamRef("mac", "eve"))))
        assertEquals(Draft(), vault.read("user", "mac", "primary"))
        assertFalse(drafts.save(member.copy(agentRef = TeamRef("other", "ada")), pending).await())
        assertFalse(drafts.save(member, pending.copy(files = listOf(Attachment("f", projectId = "x")))).await())
        assertEquals(pending, drafts.restore(member))
        val followUp = pending.copy(files = emptyList(), route = FollowUpRoute.QUEUE, activeTurn = "running")
        assertTrue(drafts.save(member, followUp).await())
        assertEquals(followUp, TeamDrafts(vault, "user", "mac", backgroundScope).restore(member))
    }
}

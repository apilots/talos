package love.talos.sessions

import love.talos.sdk.*
import org.junit.Assert.*
import org.junit.Test

class TeamTranscriptTest {
    @Test fun contactAndFileLinksAreUniqueAndNeverInferredFromText() {
        val first = TeamReceipt("e", "t", "r", "handoff", listOf("me", "", "peer", "peer"), listOf("f"), null, null)
        val snapshot = Snapshot(emptyList(), null, false, false, false, teamReceipts = listOf(
            first, first.copy(kind = "reply", text = "@other", agentIds = listOf("other")),
            first.copy(kind = "activity", turnId = "later", agentIds = listOf("peer", "another")),
            first.copy(id = "next", turnId = "later", requestId = "second", agentIds = listOf("peer")),
            first.copy(requestId = "", agentIds = listOf("other")),
        ))
        val links = snapshot.teamLinks("me")
        assertEquals(listOf("r" to "peer", "r" to "another", "second" to "peer"),
            links.flatMap { it.contacts }.map { it.request to it.peer })
        assertEquals(listOf("f"), links.flatMap { it.files }.map { it.id })
        val contact = links.first().contacts.single()
        assertTrue(contact.includes(TeamMessage("peer", "me", "reply")))
        assertTrue(contact.includes(TeamMessage("me", "peer", "question")))
        assertFalse(contact.includes(TeamMessage("peer", "another", "private")))
    }

    @Test fun firstForwardRequiresFreshSenderAndAllRecipientsOnTheSameTeam() {
        val source = TeamMember(TeamRef("mac", "a"), "A", "team", "leader", true, true, false, "kernel", 1, "reserved")
        val peer = source.copy(agentRef = TeamRef("mac", "b"), name = "B", conversationSessionId = "peer")
        fun valid(current: TeamMember) = validRecipients(source, listOf(peer), listOf(source, current))
        val other = peer.copy(agentRef = TeamRef("mac", "c"), name = "C", conversationSessionId = "third")
        val recipients = listOf(peer, other)
        assertTrue(validRecipients(source, recipients, listOf(source, other, peer)))
        assertFalse(validRecipients(source, recipients, listOf(source, peer)))
        assertFalse(validRecipients(source, recipients, listOf(source, peer, other.copy(enabled = false))))
        assertTrue(valid(peer))
        assertFalse(valid(peer.copy(name = "renamed")))
        assertFalse(valid(peer.copy(conversationSessionId = "other")))
        assertFalse(valid(peer.copy(agentRef = TeamRef("different", "b"))))
        assertFalse(valid(peer.copy(available = false)))
        assertFalse(valid(peer.copy(teamId = "moved")))
        assertFalse(validRecipients(source, listOf(peer), listOf(source.copy(enabled = false), peer)))
    }

    @Test fun followUpsRespectTheLiveTurnAndSteeringCapability() {
        val running = Snapshot(emptyList(), "active", false, false, false)
        val steer = FollowUpPolicy(FollowUpRoute.STEER, true)
        assertNull(running.teamRoute(null))
        assertNull(running.copy(activeTurnId = null).teamRoute(steer))
        assertNull(running.copy(cancelling = true).teamRoute(steer))
        assertEquals(FollowUpRoute.QUEUE, running.copy(waitingForInput = true).teamRoute(steer))
        assertEquals(FollowUpRoute.QUEUE, running.teamRoute(steer.copy(supportsSteering = false)))
        assertEquals(FollowUpRoute.QUEUE, running.teamRoute(steer.copy(route = FollowUpRoute.QUEUE)))
        assertEquals(FollowUpRoute.STEER, running.teamRoute(steer))
    }
}

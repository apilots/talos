package love.talos.sessions

import love.talos.sdk.*
import love.talos.storage.Draft
import org.junit.Assert.*
import org.junit.Test

class TeamTranscriptTest {
    @Test fun pendingEchoSurvivesOldIdenticalMessagesAndAnEarlyTurnId() {
        val old = Message("a", "old", true, "hello")
        val state = Snapshot(listOf(old), "new", false, false, false, completedTurnIds = setOf("old"))
        val pending = TeamSubmission(Draft("hello"), state.completedTurnIds)
        assertFalse(pending.published(state))
        val prompt = old.copy(id = "b", turnId = "new")
        assertFalse(pending.published(state.copy(messages = listOf(prompt.copy(steering = Steering("s", false))))))
        assertTrue(pending.published(state.copy(messages = listOf(prompt))))
        val accepted = pending.copy(draft = Draft("", files = listOf(Attachment("f")), acceptedTurn = "new"))
        assertFalse(accepted.published(state))
        assertTrue(accepted.published(state.copy(messages = listOf(prompt.copy(text = "", attachments = listOf(Attachment("f")))))))
        assertTrue(accepted.published(state.copy(activeTurnId = null, completedTurnIds = setOf("new"))))
    }

    @Test fun onlyAnActiveTurnWithNoPublishedProgressAwaitsAReply() {
        val old = Message("a", "old", false, "old reply")
        val state = Snapshot(listOf(old), "new", false, false, false)
        assertTrue(state.awaitingReply())
        val empty = Message("b", "new", false, "", activity = TurnActivity(emptyList(), Outcome.RUNNING))
        assertTrue(state.copy(messages = listOf(empty)).awaitingReply())
        assertFalse(state.copy(messages = listOf(empty.copy(text = "reply"))).awaitingReply())
        assertFalse(state.copy(waitingForInput = true).awaitingReply())
        assertFalse(state.copy(compacting = true).awaitingReply())
        assertFalse(state.copy(cancelling = true).awaitingReply())
        assertFalse(state.copy(activeTurnId = null).awaitingReply())
    }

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

    @Test fun explicitFailureShowsOneSpecificReasonAndHandoffAloneNeverFails() {
        val receipt = TeamReceipt("e", "t", "r", "failed", emptyList(), emptyList(), null, null,
            failureReason = TurnFailureReason.ACP_OPERATION)
        val activity = TurnActivity(emptyList(), Outcome.FAILED, failureReason = TurnFailureReason.MISSING_DECISION)
        val status = Message("status:t", "t", false, "", activity = activity)
        val page = Snapshot(listOf(status), null, false, false, true, setOf("t"), teamReceipts = listOf(receipt))
        assertEquals(TurnFailureReason.ACP_OPERATION, page.teamLinks("me").single().failure)
        assertEquals(TurnFailureReason.MISSING_DECISION, page.copy(teamReceipts = emptyList()).teamLinks("me").single().failure)
        assertTrue(page.copy(completedTurnIds = emptySet(), activeTurnId = "t").teamLinks("me").isEmpty())
        val handoff = receipt.copy(kind = "handoff", agentIds = listOf("peer"))
        assertNull(page.copy(messages = emptyList(), teamReceipts = listOf(handoff)).teamLinks("me").single().failure)
        assertEquals(R.string.team_turn_acp_operation, TurnFailureReason.ACP_OPERATION.teamExplanation)
        listOf(TurnFailureReason.INVALID_DECISION, TurnFailureReason.MISSING_DECISION,
            TurnFailureReason.DECISION_TOO_LONG).forEach { reason ->
            assertEquals(R.string.team_turn_no_reply, reason.teamExplanation)
        }
    }

    @Test fun editQuestionRequiresIdleWritableEmptyComposerAndExactlyOnePlainQuestion() {
        val question = Message("m", "t", true, "你的拿手绝活")
        val page = Snapshot(listOf(question), null, false, false, true, setOf("t"))
        val attachment = Attachment("file")
        fun Snapshot.question() = teamQuestion("t", true, "", emptyList())
        assertEquals(question.text, page.question())
        assertNull(page.teamQuestion("t", false, "", emptyList()))
        assertNull(page.teamQuestion("t", true, " ", emptyList()))
        assertNull(page.teamQuestion("t", true, "", listOf(attachment)))
        assertNull(page.copy(activeTurnId = "running").question())
        assertNull(page.copy(messages = listOf(question, question.copy(id = "other"))).question())
        assertNull(page.copy(completedTurnIds = setOf("other")).question())
        for (invalid in listOf(question.copy(attachments = listOf(attachment)),
            question.copy(steering = Steering("id", true)), question.copy(isPlainTextInput = false),
            question.copy(isUser = false, isSubagentReport = true))) {
            assertNull(page.copy(messages = listOf(invalid)).question())
        }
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

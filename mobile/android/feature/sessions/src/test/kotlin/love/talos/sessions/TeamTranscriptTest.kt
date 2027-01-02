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
        val identified = pending.copy(draft = pending.draft.copy(acceptedTurn = "new"), messageId = "msg:2")
        val confirmed = prompt.copy(id = "3:new:msg:2")
        assertFalse(identified.published(state.copy(messages = listOf(prompt))))
        assertFalse(identified.published(state.copy(messages = listOf(confirmed.copy(text = "")))))
        assertTrue(identified.published(state.copy(messages = listOf(confirmed))))
        assertTrue(pending.published(state.copy(messages = listOf(confirmed))))
        assertTrue(identified.copy(messageId = null).published(state.copy(messages = listOf(prompt))))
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
            first.copy(kind = "activity", turnId = "later", fileIds = emptyList(), agentIds = listOf("peer", "another")),
            first.copy(id = "next", turnId = "later", fileIds = emptyList(), requestId = "second", agentIds = listOf("peer")),
            first.copy(requestId = "", agentIds = listOf("other")),
        ))
        assertEquals(mapOf("r" to "e"), listOf(first).handoffs())
        assertEquals(mapOf("second" to "next"), snapshot.teamReceipts.handoffs())
        val links = snapshot.teamLinks("me")
        assertEquals(listOf("r" to "peer", "r" to "another", "second" to "peer"),
            links.flatMap { it.contacts }.map { it.request to it.peer })
        assertEquals(listOf("f"), links.flatMap { it.files }.map { it.id })
        val contact = links.first().contacts.single()
        assertTrue(contact.includes(TeamMessage("peer", "me", "reply")))
        assertTrue(contact.includes(TeamMessage("me", "peer", "question")))
        assertFalse(contact.includes(TeamMessage("peer", "another", "private")))
    }

    @Test fun publicAcknowledgementAndDeliveryUseSeparateTurnsAndSurviveAnInPlaceUpdate() {
        val ack = TeamReceipt("ack", "a", "work", "handoff", listOf("peer"), emptyList(), "Checking", null,
            messageId = "published")
        val reply = ack.copy(id = "done", turnId = "b", kind = "reply", messageId = "primary-outcome:b:2",
            text = "Done", fileIds = listOf("file", "file", ""))
        val page = Snapshot(emptyList(), "a", false, false, false, teamReceipts = listOf(ack))
        assertNull(page.primaryState().activeTurnId)
        assertEquals(listOf("Checking"), page.teamMessages().map { it.text })
        val inPlace = page.copy(teamReceipts = listOf(ack.copy(kind = "activity", text = null)))
        assertEquals("Checking", inPlace.primaryHistory(page).teamMessages().single().text)
        assertTrue(inPlace.copy(historyGeneration = 2).primaryHistory(page).teamMessages().isEmpty())
        val updated = page.copy(teamReceipts = listOf(ack.copy(kind = "activity"), reply, reply),
            completedTurnIds = setOf("a", "b"))
        assertEquals(listOf("Checking", "Done"), updated.teamMessages().map { it.text })
        assertEquals(listOf("file"), updated.teamLinks("me").flatMap { it.files }.map { it.id })
        assertTrue(updated.teamReceipts.handoffs().isEmpty())
        val rows = listOf(Message("1:a:published", "a", false, "Checking now"), Message("1:b:primary-outcome:b:2", "b", false, "Done"))
        assertEquals(rows, updated.copy(messages = rows).teamMessages())
        val other = Message("1:b:other", "b", false, "Done")
        assertEquals(listOf(other, rows.last()), updated.copy(messages = listOf(other), teamReceipts = listOf(reply))
            .teamMessages())
        assertEquals(listOf(other), updated.copy(messages = listOf(other), teamReceipts = listOf(reply.copy(messageId = null)))
            .teamMessages())
        assertEquals(listOf("Checking"), page.copy(teamReceipts = listOf(ack.copy(kind = "stopped"))).teamMessages().map { it.text })
    }

    @Test fun lateReturnKeepsForegroundAndNeverMatchesANewSubmission() {
        val row = Message("q", "new", true, "Check again")
        val active = Snapshot(listOf(row), "new", false, false, false)
        val reply = TeamReceipt("reply", "old", "r", "reply", emptyList(), emptyList(), "Ready", null)
        val tail = Snapshot(emptyList(), null, false, false, false, setOf("old"), teamReceipts = listOf(reply))
        val pending = TeamSubmission(Draft(row.text, acceptedTurn = "new"), emptySet())
        assertFalse(pending.published(tail))
        val next = tail.primaryHistory(active)
        assertTrue(next.awaitingReply())
        assertEquals(listOf("Ready", row.text), next.teamMessages().map { it.text })
        assertEquals("new", next.stopTarget(pending))
        assertNull(next.stopTarget(pending.copy(draft = Draft(row.text))))
        assertNull(next.copy(cancelling = true).stopTarget(null))
        assertNull(next.copy(reconnecting = true).stopTarget(null))
        val handoff = reply.copy(turnId = "new", kind = "handoff")
        assertEquals(mapOf("r" to row.text), active.copy(teamReceipts = listOf(handoff)).requestTitles())
        assertEquals(mapOf("r" to "Ready"), tail.copy(teamReceipts = listOf(handoff)).requestTitles())
        assertNull(next.copy(pendingUserAction = true).stopTarget(null))
        assertNull(next.copy(activeTurnId = " ").stopTarget(null))
        assertNull(tail.copy(completedTurnIds = setOf("old", "new")).primaryHistory(active).activeTurnId)
    }

    @Test fun requestGroupsKeepBranchesDistinctAndIncludeHandoffsBeforeTheFirstPoll() {
        val branch = TeamDelegation("one", "r", "peer", false)
        val second = branch.copy(id = "delegation-456789", queued = true)
        val other = branch.copy(id = "three", requestId = "another")
        val groups = listOf(branch, other, second).requestGroups(setOf("r", "pending"))
        assertEquals(listOf(branch, second), groups["r"])
        assertEquals("Alex · 456789", second.label("Alex", groups.getValue("r")))
        assertEquals("Alex · 560_1", second.copy(id = "agent_560_1").label("Alex", groups.getValue("r")))
        assertEquals("Alex", other.label("Alex", groups.getValue("another")))
        assertEquals(listOf(other), groups["another"])
        assertTrue(groups.getValue("pending").isEmpty())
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
        assertEquals(R.string.team_turn_codex_thread_active_writer, TurnFailureReason.CODEX_THREAD_ACTIVE_WRITER.teamExplanation)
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
        assertNull(running.copy(compacting = true).teamRoute(steer))
        assertEquals(FollowUpRoute.QUEUE, running.copy(pendingUserAction = true).teamRoute(steer))
        assertEquals(FollowUpRoute.QUEUE, running.copy(waitingForInput = true).teamRoute(steer))
        assertEquals(FollowUpRoute.QUEUE, running.teamRoute(steer.copy(supportsSteering = false)))
        assertEquals(FollowUpRoute.QUEUE, running.teamRoute(steer.copy(route = FollowUpRoute.QUEUE)))
        assertEquals(FollowUpRoute.STEER, running.teamRoute(steer))
    }
}

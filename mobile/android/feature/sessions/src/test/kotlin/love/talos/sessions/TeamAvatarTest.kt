package love.talos.sessions

import kotlinx.coroutines.runBlocking
import love.talos.sdk.*
import org.junit.Assert.*
import org.junit.Test

class TeamAvatarTest {
    private val peer = TeamMember(TeamRef("mac", "a"), "A", "team", "member", true, true, false, "kernel", 1)
    private val branch = TeamDelegation("b", "r", peer.id, queued = true)

    @Test fun executionPrecedenceDoesNotPromoteToolsFromSettledTurns() {
        val tool = ToolStep("call", "tool", ToolStep.State.RUNNING, null, null, null, null, emptyList())
        val message = Message("m", "active", false, "", activity = TurnActivity(listOf(tool), Outcome.RUNNING))
        val live = Snapshot(listOf(message), "active", false, false, false)
        assertEquals(AgentStatus.WORKING, live.activityStatus())
        assertEquals(AgentStatus.PAUSED, live.activityStatus(stopping = true))
        assertEquals(AgentStatus.WAITING, live.copy(waitingForInput = true).activityStatus(stopping = true))
        val idle = live.copy(activeTurnId = null)
        assertEquals(AgentStatus.IDLE, idle.activityStatus())
        assertEquals(AgentStatus.THINKING, idle.activityStatus(awaiting = true))
        assertEquals(AgentStatus.RETRYING, idle.activityStatus(awaiting = true, retrying = true))
        assertEquals(AgentStatus.THINKING, live.copy(activeTurnId = "new").activityStatus())
        assertEquals(AgentStatus.IDLE, live.copy(completedTurnIds = setOf("active")).activityStatus())
        assertEquals(AgentStatus.RETRYING, live.copy(reconnecting = true).activityStatus())
        assertEquals(AgentStatus.PAUSED, live.copy(reconnecting = true, cancelling = true).activityStatus())
        assertEquals(AgentStatus.WAITING, live.copy(waitingForInput = true, cancelling = true).activityStatus())
        assertEquals(AgentStatus.PAUSED, peer.copy(enabled = false, available = false).avatarStatus(AgentStatus.WAITING))
        assertEquals(AgentStatus.OFFLINE, peer.copy(available = false).avatarStatus(AgentStatus.WAITING))
        assertEquals(AgentStatus.WORKING, peer.avatarStatus(AgentStatus.WORKING, AgentStatus.COMPLETED))
        assertEquals(AgentStatus.WAITING, peer.avatarStatus(AgentStatus.WAITING, AgentStatus.WORKING))
        assertEquals(AgentStatus.THINKING, peer.avatarStatus(AgentStatus.THINKING, AgentStatus.QUEUED))
    }

    @Test fun downstreamWaitOverridesQueueAndTeamProgressAcrossTurns() {
        val active = branch.copy(id = "a", queued = false)
        val wait = active.copy(id = "w", waitingSessionIds = listOf("downstream"))
        assertEquals(AgentStatus.QUEUED, listOf(branch).branchStatuses()[peer.id])
        assertEquals(AgentStatus.WORKING, listOf(active, branch).branchStatuses()[peer.id])
        val statuses = listOf(wait, active, branch).branchStatuses()
        assertEquals(AgentStatus.WAITING, statuses[peer.id])
        assertEquals(AgentStatus.WORKING, AgentStatus.WORKING.primaryStatus(false, statuses.values))
        assertEquals(AgentStatus.THINKING, AgentStatus.THINKING.primaryStatus(true, statuses.values))
        assertEquals(AgentStatus.WAITING, AgentStatus.IDLE.primaryStatus(false, statuses.values))
        assertEquals(AgentStatus.COLLABORATING, AgentStatus.COMPLETED.primaryStatus(true, emptyList()))
        assertEquals(AgentStatus.COLLABORATING, AgentStatus.IDLE.primaryStatus(false, listOf(AgentStatus.QUEUED)))
    }

    @Test fun delegationPollSurvivesBranchCreationAndTransientFailures() = runBlocking {
        val progress = BranchProgress()
        val empty = TeamDelegations(emptyList())
        val waiting = TeamDelegations(listOf(branch.copy(waitingSessionIds = listOf("child"))))
        assertNotNull(progress.poll(keepPolling = true, now = { 0L }) { empty })
        assertNotNull(progress.poll(false, { 1L }) { waiting })
        assertNotNull(progress.poll(false) { throw TalosException(TalosException.Reason.NETWORK) })
        assertTrue(progress.failed)
        assertEquals(waiting, progress.snapshot)
        assertNull(progress.poll(false, { 2L }) { empty })
        assertFalse(progress.failed)
        assertEquals(empty, progress.snapshot)
        assertNull(progress.poll(true) { throw TalosException(TalosException.Reason.FORBIDDEN) })
        assertTrue(progress.failed)
        assertNull(progress.snapshot)
    }

    @Test fun delayedDelegationReadCannotUndoCancellation() = runBlocking {
        val progress = BranchProgress()
        val cancelled = TeamDelegations(emptyList())
        assertNull(progress.poll(true, { 1L }) {
            progress.accept(cancelled, 0L)
            progress.revision++
            TeamDelegations(listOf(branch))
        })
        assertEquals(cancelled, progress.snapshot)
    }

    @Test fun onlyExplicitLiveCompletionsCelebrateAndReplacementClearsImmediately() {
        val progress = BranchProgress()
        val running = TeamDelegations(listOf(branch))
        val done = TeamDelegations(emptyList(), listOf(branch.id))
        progress.accept(done, 0)
        assertTrue(progress.expires.isEmpty())
        progress.accept(running, 1)
        progress.accept(TeamDelegations(emptyList()), 2)
        assertTrue(progress.expires.isEmpty())
        progress.accept(running, 3)
        progress.accept(done, 4)
        assertEquals(mapOf(peer.id to 2604L), progress.expires)
        progress.accept(running, 5)
        assertTrue(progress.expires.isEmpty())
        progress.accept(done.copy(items = listOf(branch.copy(id = "new"))), 6)
        assertTrue(progress.expires.isEmpty())
        progress.accept(done.copy(completedIds = listOf("new")), 7)
        progress.expire(2607)
        assertTrue(progress.expires.isEmpty())
        progress.accept(running, 3000)
        progress.reset()
        progress.accept(done, 3001)
        assertTrue(progress.expires.isEmpty())
    }

    @Test fun delayedReadsCannotReviveSettledTurnsOrHideANewerAction() {
        val snapshot = Snapshot(emptyList(), "t", false, false, false, historyGeneration = 2, lastEventSeq = 10)
        assertTrue(snapshot.olderThan(snapshot.copy(lastEventSeq = 11)))
        assertTrue(snapshot.olderThan(snapshot.copy(activeTurnId = null, completedTurnIds = setOf("t"))))
        assertFalse(snapshot.olderThan(snapshot.copy(lastEventSeq = 12, historyGeneration = 1)))
        assertTrue(snapshot.olderThan(snapshot.copy(historyGeneration = 3)))
        assertEquals(AgentStatus.WAITING, snapshot.copy(pendingUserAction = true, reconnecting = true).activityStatus())
    }

    @Test fun staleOutcomesAndReplayStayQuiet() {
        val turn = PrimaryCompletion("t", 10, failed = false)
        assertNull(turn.liveStatus(turn, 11))
        assertNull(turn.liveStatus(null, 21))
        assertEquals(AgentStatus.COMPLETED, turn.liveStatus(null, 7))
        assertNull(turn.copy(occurredAt = 25).liveStatus(null, 12))
        assertEquals(AgentStatus.COMPLETED, turn.liveStatus(null, 12))
        assertEquals(AgentStatus.FAILED, turn.copy(failed = true).liveStatus(null, 12))
    }

    @Test fun liveReactionsRespectActivityAndTheRepeatBoundary() {
        assertTrue(AgentStatus.IDLE.reaction(649) in listOf("startle", "shake", "hop"))
        assertTrue(AgentStatus.IDLE.reaction(650) in listOf("wink", "nod", "laugh"))
        assertEquals("glance", AgentStatus.THINKING.reaction(12))
        assertEquals("shake", AgentStatus.FAILED.reaction(900))
        assertEquals("nod", AgentStatus.COLLABORATING.reaction(300))
        assertNull(AgentStatus.COMPLETED.reaction(0))
        assertNull(AgentStatus.PAUSED.reaction(0))
        assertNull(AgentStatus.OFFLINE.reaction(0))
    }

    @Test fun statusChangesBlendFromTheDisplayedPoseAndNeverInterpolateAtlasIndices() {
        val motion = AvatarTransition()
        val idle = FloatArray(21)
        val busy = FloatArray(21) { 10f }
        motion.frame("idle", 50, idle, true)
        assertEquals(0f, motion.frame("thinking", 0, busy, true)[0])
        val middle = motion.frame("thinking", 2, busy, true)
        assertTrue(middle[0] in 4f..5f)
        assertEquals(10f, middle[5])
        val last = middle[0]
        assertEquals(last, motion.frame("working", 0, idle, true)[0])
        assertEquals(0f, motion.frame("working", 5, idle, true)[0])
        assertEquals(10f, motion.frame("paused", 0, busy, false)[0])
    }

    @Test fun selectingAnotherAvatarTypeClearsIncompatibleFields() {
        val draft = TeamDraft("a", "team", imageId = "f")
        val preset = draft.withAvatar(AvatarStyle("octo", "red", "jelly"))
        assertEquals("jelly", preset.material)
        assertNull(preset.imageId)
        val character = preset.withAvatar(AvatarStyle("talosCat"), character = true)
        assertNull(character.material)
        assertEquals("ink", character.color)
        assertEquals(draft, character.withImage("f"))
        assertEquals(125, frameIndex(125, 126))
        assertEquals(36, frameIndex(126, 126))
        assertEquals(36, frameIndex(216, 126))
    }
}

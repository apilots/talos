package love.talos.android

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.test.*
import love.talos.account.AccountComputer
import love.talos.sdk.*
import love.talos.storage.*
import org.junit.Assert.*
import org.junit.Test

internal class MemoryVault : Vault {
    var saved: Credential? = null
    var failReceipt = false
    private val drafts = mutableMapOf<Triple<String, String, String?>, Draft>()
    override suspend fun credential() = saved
    override suspend fun save(credential: Credential) { saved = credential }
    override suspend fun read(user: String, computer: String, session: String?) =
        drafts[Triple(user, computer, session)] ?: Draft()
    override suspend fun write(user: String, computer: String, session: String?, draft: Draft) {
        check(!failReceipt || draft != Draft())
        drafts[Triple(user, computer, session)] = draft
    }
    override suspend fun removeSession(user: String, computer: String, rootKey: String, sidePrefix: String) {
        drafts.keys.removeAll { (u, c, k) -> u == user && c == computer && (k == rootKey || k?.startsWith(sidePrefix) == true) }
    }
    override suspend fun clear() { drafts.clear(); saved = null }
}

internal class TestGateway : Gateway {
    val requests = mutableListOf<Pair<String, String>>()
    var loseResponse = false
    var staleFile = false
    var running = false
    var delayFirstPrompt = false
    var streams = 0
    var stopped: Pair<String, String>? = null
    private var messages = emptyList<Message>()
    override suspend fun recent(cursor: String?) = SessionPage(emptyList(), null)
    override suspend fun projects(): List<SessionProject> = emptyList()
    override suspend fun projectSessions(projectId: String, cursor: String?) = recent(cursor)
    override suspend fun allRecent(cursor: String?) = recent(cursor)
    override suspend fun directory(path: String?): ProjectDirectory = error("unused")
    override suspend fun createProject(name: String, directory: String): SessionProject = error("unused")
    override suspend fun renameProject(projectId: String, name: String): SessionProject = error("unused")
    val decisions = mutableListOf<Pair<PendingAction, Answer>>()
    var action: PendingAction? = null
    var sentFiles = emptyList<Attachment>()
    var sentProject: String? = null
    var sentOptions: ProviderOptions? = null
    var followUps = 0
    var compacting = false
    val withdrawals = mutableListOf<Pair<String, String>>()
    fun addSteer(id: String) {
        messages = messages + Message("row-$id", messages.last().turnId, true, id, steering = Steering(id, false))
    }

    override suspend fun withdrawInput(sessionId: String, turnId: String, messageId: String, requestId: String): Withdrawal {
        check(messages.any { it.turnId == turnId && it.steering?.messageId == messageId })
        withdrawals += messageId to requestId
        if (loseResponse) throw TalosException(TalosException.Reason.NETWORK)
        messages = messages.filterNot { it.steering?.messageId == messageId }
        return Withdrawal(4, WithdrawalOutcome.WITHDRAWN)
    }

    override suspend fun followUp(sessionId: String, turnId: String, requestId: String, text: String,
                                  route: FollowUpRoute, projectId: String?, attachments: List<Attachment>,
                                  activation: ModeActivation?, replay: Boolean) {
        followUps++
        if (loseResponse) throw TalosException(TalosException.Reason.NETWORK)
    }

    override suspend fun resolve(action: PendingAction, answer: Answer) {
        decisions += action to answer
        this.action = null
        running = false
    }
    override suspend fun send(sessionId: String, requestId: String, text: String, newSession: Boolean,
                              projectId: String?, attachments: List<Attachment>,
                              activation: ModeActivation?, options: ProviderOptions?, gitPlacement: GitPlacement?): Admission {
        if (staleFile) throw TalosException(TalosException.Reason.INVALID_RESPONSE, attachmentCheckFailed = true)
        sentFiles = attachments
        sentProject = projectId
        sentOptions = options
        requests.add(sessionId to requestId)
        if (loseResponse) throw TalosException(TalosException.Reason.NETWORK)
        messages = messages + Message(requestId, requestId, true, text)
        return Admission(requestId, AdmissionStatus.ACCEPTED)
    }
    override suspend fun snapshot(sessionId: String) =
        Snapshot(messages, if (running) messages.last().turnId else null, action != null, false, false, pendingAction = action, compacting = compacting)
    override fun observe(sessionId: String) = flow {
        streams++
        try {
            if (delayFirstPrompt) {
                emit(snapshot(sessionId).copy(messages = emptyList()))
                kotlinx.coroutines.delay(300)
            }
            emit(snapshot(sessionId))
            if (running) awaitCancellation()
        } finally { streams-- }
    }
    override suspend fun stop(sessionId: String, turnId: String): StopOutcome {
        stopped = sessionId to turnId
        running = false
        return StopOutcome.CANCELLED
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class ConversationTest {
    private val vault = MemoryVault()
    private val gateway = TestGateway()
    private fun TestScope.open() = Conversation(backgroundScope, gateway, vault, "user", "mac", null) { fail() }
        .also { runCurrent() }

    @Test fun busyRootNeverForwardsSideCommandsAndChildRetriesUseTheirOriginalReceipt() = runTest {
        val calls = mutableListOf<Triple<String, String?, String>>()
        val main = Snapshot(emptyList(), "mainTurn", false, false, false)
        var child = Snapshot(emptyList(), "childTurn", false, false, false)
        val service = object : Gateway by gateway {
            override fun observe(sessionId: String) = flow {
                emit(if (sessionId == "root") main else child)
            }
            override suspend fun askSide(rootId: String, sideId: String?, requestId: String, text: String,
                                         projectId: String?, attachments: List<Attachment>, options: ProviderOptions?): SideTurn {
                assertEquals("root", rootId)
                assertEquals("project", projectId)
                assertTrue(attachments.isEmpty())
                calls += Triple(text, sideId, requestId)
                if (calls.size == 1) throw TalosException(TalosException.Reason.NETWORK)
                return SideTurn("discussion", "childTurn")
            }
        }
        val parent = Conversation(backgroundScope, service, vault, "user", "mac",
            SessionSummary("root", "title", 0, true, "kernel", "project")) { fail() }
        runCurrent()
        val file = Attachment("id", "f.png", "image/png", 1, "project")
        parent.attach(file)
        parent.edit("/Side hello")
        for (route in FollowUpRoute.entries) parent.send(route)
        runCurrent()
        assertEquals(0, gateway.followUps)
        val side = checkNotNull(parent.child("root", null, null))
        side.startSide("hello") { parent.consumeCommand("/Side hello") }
        runCurrent()
        assertEquals("", parent.chat.value.draft)
        assertEquals(listOf(file), parent.chat.value.files)
        assertEquals(Problem.UNCONFIRMED, side.chat.value.problem)
        side.close()
        val restored = checkNotNull(parent.child("root", null, null))
        runCurrent()
        assertEquals(1, calls.size)
        restored.retry()
        runCurrent()
        assertEquals(calls[0], calls[1])
        assertEquals("hello", calls.first().first)
        assertNull(calls.first().second)
        restored.stop()
        runCurrent()
        assertEquals("discussion" to "childTurn", gateway.stopped)
        assertEquals("mainTurn", parent.chat.value.snapshot?.activeTurnId)
        child = child.copy(activeTurnId = null)
        restored.retry()
        runCurrent()
        val saved = SideChat("discussion", "Plan", SessionChild.Status.COMPLETED, 1, "model", "demo", null, "askForApproval")
        child = child.copy(activeTurnId = "remote")
        restored.refreshSide(saved, saved.copy(status = SessionChild.Status.RUNNING, statusAt = 2))
        runCurrent()
        assertEquals("remote", restored.chat.value.snapshot?.activeTurnId)
        child = child.copy(activeTurnId = null)
        restored.retry()
        runCurrent()
        restored.changeOptions(ProviderOptions(permission = "askForApproval"))
        restored.edit("again")
        restored.send()
        runCurrent()
        assertEquals("discussion", calls.last().second)
        assertNull(restored.chat.value.options)
        assertTrue(gateway.requests.isEmpty())
    }

    @Test fun deletingRootClearsOnlyItsSideDraftsAcrossGenerations() = runTest {
        val parent = Conversation(backgroundScope, gateway, vault, "user", "mac",
            SessionSummary("root", "chat", 0, false, "kernel")) { fail() }
        runCurrent()
        val draft = SideParent("root", 1, null).key(null)
        val reply = SideParent("root", 2, null).key("reply")
        val other = SideParent("root/1", 1, null).key("other")
        for (key in listOf(draft, reply, other)) vault.write("user", "mac", key, Draft("keep"))
        vault.write("user", "pc", draft, Draft("pc"))
        parent.deleted()
        runCurrent()
        assertEquals(Draft(), vault.read("user", "mac", draft))
        assertEquals(Draft(), vault.read("user", "mac", reply))
        assertEquals("keep", vault.read("user", "mac", other).text)
        assertEquals("pc", vault.read("user", "pc", draft).text)
    }

    @Test fun onlyFreshFinalAnswersMarkRepliesAndAppendIsExplicit() = runTest {
        val saved = SideChat("side", "Plan", SessionChild.Status.COMPLETED, 1, "model", "demo", null, "askForApproval")
        var rows = listOf(saved)
        var history = Snapshot(listOf(Message("partial", "t", false, "progress")), null, false, false, false, setOf("t"))
        val service = object : Gateway by gateway {
            override suspend fun sideChats(sessionId: String) = rows
            override suspend fun snapshot(sessionId: String) = history
        }
        val directory = SideDirectory(service, "parent")
        directory.refresh()
        assertTrue(directory.unread.isEmpty())
        rows = listOf(saved.copy(statusAt = 2))
        directory.refresh()
        assertTrue(directory.unread.isEmpty())
        history = history.copy(messages = listOf(Message("done", "t", false, "answer",
            reply = ReplyInfo(null, null, null, null, null, null))))
        rows = listOf(saved.copy(statusAt = 3))
        directory.refresh()
        assertTrue(directory.unread.isEmpty())
        history = history.copy(messages = listOf(Message("new", "t2", false, "answer",
            reply = ReplyInfo(3000, null, null, null, null, null))), completedTurnIds = setOf("t", "t2"))
        directory.refresh()
        assertEquals(setOf(saved.id), directory.unread)
        directory.observed(saved.id, history)
        directory.refresh()
        assertTrue(directory.unread.isEmpty())
        assertNull(history.copy(interrupted = true).finalAnswer())
        val main = Chat("main", history, draft = "keep", loading = false)
        assertEquals("keep\n\n> /clear", main.withAnswer(" /clear"))
        assertNull(main.copy(pending = "sent").withAnswer("answer"))
        assertNull(main.copy(draft = "keep\n\nanswer").withAnswer("answer"))
    }

    @Test fun staleUploadRestoresEditableDraftAndProjectDraftsDoNotLeak() = runTest {
        val project = SessionProject("folder", "Project", "/folder", 0, true)
        fun projectChat() = Conversation(backgroundScope, gateway, vault, "user", "mac", null, project) { fail() }
            .also { runCurrent() }
        val first = projectChat()
        first.edit("review")
        val file = Attachment("file", "a.png", "image/png", 23, project.id)
        first.attach(file)
        first.close()
        runCurrent()
        assertTrue(open().chat.value.files.isEmpty())
        val restored = projectChat()
        assertEquals(listOf(file), restored.chat.value.files)
        gateway.staleFile = true
        restored.send()
        runCurrent()
        assertEquals(Problem.SEND, restored.chat.value.problem)
        assertEquals("review", restored.chat.value.draft)
        assertEquals(listOf(file), restored.chat.value.files)
        restored.remove(file)
        gateway.staleFile = false
        restored.send()
        runCurrent()
        assertEquals(project.id, gateway.sentProject)
        assertTrue(gateway.sentFiles.isEmpty())
        assertEquals(1, gateway.requests.size)
    }

    @Test fun identicalSessionIdsAcrossProjectsRetainOnlyTheirOwnDrafts() = runTest {
        fun chat(project: String?) = Conversation(backgroundScope, gateway, vault, "user", "mac",
            SessionSummary("same", "Title", 1, false, "codex", project)) { fail() }.also { runCurrent() }
        val first = chat("a")
        first.edit("private")
        first.attach(Attachment("file", projectId = "a"))
        first.changeOptions(ProviderOptions("kernel"))
        assertNull(first.chat.value.options)
        first.close()
        listOf("b", null).forEach {
            val other = chat(it)
            assertEquals("", other.chat.value.draft)
            assertTrue(other.chat.value.files.isEmpty())
            other.close()
        }
        val restored = chat("a")
        assertEquals("private", restored.chat.value.draft)
        assertEquals("file", restored.chat.value.files.single().id)
    }

    @Test fun acceptedIdAloneKeepsOutgoingUntilThePromptIsVisible() = runTest {
        val chat = open()
        gateway.running = true
        gateway.delayFirstPrompt = true
        chat.edit("delayed")
        chat.send()
        runCurrent()
        assertEquals(gateway.requests.single().second, chat.chat.value.snapshot?.activeTurnId)
        assertEquals("delayed", chat.chat.value.pending)
        assertTrue(chat.chat.value.snapshot!!.messages.isEmpty())
        advanceTimeBy(301)
        assertNull(chat.chat.value.pending)
        assertEquals("delayed", chat.chat.value.snapshot!!.messages.single().text)
        assertEquals(1, gateway.requests.size)
        chat.close()
    }

    @Test fun acceptedReceiptSurvivesLocalCleanupFailureWithoutResubmission() = runTest {
        val chat = open()
        vault.failReceipt = true
        chat.edit("once")
        chat.send()
        runCurrent()
        assertEquals(Problem.STORAGE, chat.chat.value.problem)
        assertEquals(gateway.requests.single().first, chat.chat.value.sessionId)
        vault.failReceipt = false
        chat.retry()
        runCurrent()
        assertEquals(1, gateway.requests.size)
        assertNull(chat.chat.value.pending)
        assertNull(chat.chat.value.problem)
        assertEquals(Draft(), vault.read("user", "mac", null))
    }

    @Test fun fileOnlyDraftRequiresTextInAutomationModes() = runTest {
        val chat = open()
        chat.attach(Attachment("file"))
        for (mode in listOf(Mode.GOAL, Mode.LOOP)) {
            chat.changeMode(mode)
            chat.send()
            runCurrent()
            assertNull(chat.chat.value.problem)
            assertTrue(gateway.requests.isEmpty())
        }
        chat.changeMode(null)
        chat.send()
        runCurrent()
        assertEquals(1, gateway.requests.size)
    }

    @Test fun admissionAndFollowUpClearTheirOwnDrafts() = runTest {
        val chat = open()
        chat.edit("first")
        chat.send()
        chat.send()
        runCurrent()
        val session = gateway.requests.single().first
        assertEquals(session, chat.chat.value.sessionId)
        chat.edit("follow up")
        chat.send()
        runCurrent()
        assertEquals(2, gateway.requests.size)
        assertEquals(session, gateway.requests.last().first)
        assertTrue(vault.read("user", "mac", "/session/$session").text.isEmpty())
        assertTrue(vault.read("user", "mac", null).text.isEmpty())
        assertEquals(listOf("first", "follow up"), chat.chat.value.snapshot?.messages?.map { it.text })
    }

    @Test fun draftDoesNotRestoreElevatedAccessAndContinuationDoesNotOverrideSettings() = runTest {
        val draft = open()
        draft.edit("check")
        draft.changeOptions(ProviderOptions(provider = "codex", permission = "fullAccess"))
        draft.changeMode(Mode.LOOP)
        draft.changeMode(Mode.GOAL)
        draft.close()
        runCurrent()
        val restored = open()
        assertEquals(Mode.GOAL, restored.chat.value.mode)
        assertEquals(ProviderOptions("codex"), restored.chat.value.options)
        restored.changeMode(null)
        restored.send()
        runCurrent()
        assertEquals("codex", gateway.sentOptions?.provider)
        restored.edit("continue")
        restored.send()
        runCurrent()
        assertNull(gateway.sentOptions)
    }

    @Test fun withdrawingDuringCompactionIsScopedAndPreservesTheNewDraft() = runTest {
        val chat = open()
        gateway.running = true
        chat.edit("first")
        chat.send()
        runCurrent()
        gateway.addSteer("a")
        gateway.addSteer("b")
        gateway.compacting = true
        chat.retry()
        runCurrent()
        chat.edit("new draft")
        chat.send(FollowUpRoute.STEER)
        val rows = checkNotNull(chat.chat.value.snapshot).messages
        gateway.loseResponse = true
        chat.withdraw(rows.first())
        chat.withdraw(rows[1])
        chat.withdraw(rows[1])
        assertEquals(setOf("row-a"), chat.chat.value.withdrawing)
        runCurrent()
        assertEquals(rows, chat.chat.value.snapshot?.messages)
        gateway.loseResponse = false
        chat.withdraw(rows[1])
        runCurrent()
        assertEquals(listOf("a", "a"), gateway.withdrawals.map { it.first })
        assertEquals(1, gateway.withdrawals.map { it.second }.distinct().size)
        assertEquals(listOf(rows.first(), rows.last()), chat.chat.value.snapshot?.messages)
        assertEquals(WithdrawalOutcome.WITHDRAWN, chat.chat.value.withdrawalFeedback?.outcome)
        assertEquals("new draft", chat.chat.value.draft)
        assertEquals(0, gateway.followUps)
        assertNull(gateway.stopped)
        chat.close()
    }

    @Test fun receivedFollowUpDoesNotReplayWhenCleanupFails() = runTest {
        val chat = open()
        gateway.running = true
        chat.edit("first")
        chat.send()
        runCurrent()
        vault.failReceipt = true
        chat.edit("steer")
        chat.send(FollowUpRoute.STEER)
        runCurrent()
        assertEquals(Problem.STORAGE, chat.chat.value.problem)
        vault.failReceipt = false
        chat.retry()
        runCurrent()
        assertEquals(1, gateway.followUps)
        assertNull(chat.chat.value.pending)
        assertNull(chat.chat.value.problem)
        assertEquals(1, gateway.streams)
        chat.close()
    }

    @Test fun uncertainQueueWriteRefreshesWithoutPostingADuplicate() = runTest {
        val chat = open()
        gateway.running = true
        chat.edit("first")
        chat.send()
        runCurrent()
        gateway.loseResponse = true
        chat.edit("check")
        chat.send(FollowUpRoute.QUEUE)
        chat.visible(false)
        chat.visible(true)
        runCurrent()
        assertFalse(chat.chat.value.loading)
        assertEquals(Problem.UNCONFIRMED, chat.chat.value.problem)
        chat.retry()
        runCurrent()
        assertEquals(1, gateway.followUps)
        assertEquals("check", chat.chat.value.draft)
        assertNull(chat.chat.value.problem)
        chat.close()
    }

    @Test fun uncertainWriteRestoresItsIdentityWithoutAutomaticReplay() = runTest {
        gateway.loseResponse = true
        val chat = open()
        chat.edit("one")
        chat.send()
        runCurrent()
        chat.close()
        val restored = open()
        assertEquals(Problem.UNCONFIRMED, restored.chat.value.problem)
        assertEquals(1, gateway.requests.size)
        gateway.loseResponse = false
        restored.retry()
        runCurrent()
        assertEquals(2, gateway.requests.size)
        assertEquals(gateway.requests.first(), gateway.requests.last())
        assertNull(restored.chat.value.problem)
    }

    @Test fun backgroundCancelsStreamAndStopUsesOriginalTurn() = runTest {
        gateway.running = true
        val chat = open()
        chat.edit("go")
        chat.send()
        runCurrent()
        assertEquals(1, gateway.streams)
        chat.visible(false)
        runCurrent()
        assertEquals(0, gateway.streams)
        chat.visible(true)
        runCurrent()
        assertEquals(1, gateway.streams)
        chat.stop()
        runCurrent()
        assertEquals(gateway.requests.single(), gateway.stopped)
        assertNull(chat.chat.value.snapshot?.activeTurnId)
    }

    @Test fun draftFollowsAccountAndComputer() = runTest {
        val workspace = Workspace(backgroundScope, gateway, vault, "user", AccountComputer("mac", "Mac", true)) { fail() }
        workspace.open()
        runCurrent()
        workspace.chat.value!!.edit("private")
        workspace.back()
        runCurrent()
        assertTrue(vault.read("user", "pc", null).text.isEmpty())
        assertTrue(vault.read("other", "mac", null).text.isEmpty())
        workspace.open()
        runCurrent()
        assertEquals("private", workspace.chat.value!!.chat.value.draft)
        val old = workspace.chat.value!!
        old.edit("last keystroke")
        workspace.close()
        old.edit("late callback")
        runCurrent()
        assertEquals("last keystroke", open().chat.value.draft)
    }
}

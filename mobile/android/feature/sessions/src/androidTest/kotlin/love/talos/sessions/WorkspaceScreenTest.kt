package love.talos.sessions

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import kotlinx.coroutines.flow.MutableStateFlow
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.flow.Flow
import love.talos.sdk.*
import love.talos.ui.TalosTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

internal abstract class WorkspaceTestGateway : Gateway {
    override suspend fun recent(cursor: String?): SessionPage = error("unused")
    override suspend fun projects(): List<SessionProject> = error("unused")
    override suspend fun projectSessions(projectId: String, cursor: String?): SessionPage = error("unused")
    override suspend fun allRecent(cursor: String?): SessionPage = error("unused")
    override suspend fun directory(path: String?): ProjectDirectory = error("unused")
    override suspend fun createProject(name: String, directory: String): SessionProject = error("unused")
    override suspend fun renameProject(projectId: String, name: String): SessionProject = error("unused")
    override suspend fun resolve(action: PendingAction, answer: Answer): Unit = error("unused")
    override suspend fun send(
        sessionId: String, requestId: String, text: String, newSession: Boolean, projectId: String?,
        attachments: List<Attachment>, activation: ModeActivation?, options: ProviderOptions?, gitPlacement: GitPlacement?,
    ): Admission = error("unused")
    override suspend fun snapshot(sessionId: String): Snapshot = error("unused")
    override fun observe(sessionId: String): Flow<Snapshot> = error("unused")
    override suspend fun stop(sessionId: String, turnId: String): StopOutcome = error("unused")
}

class WorkspaceScreenTest {
    @get:Rule val compose = createComposeRule()
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private fun label(id: Int) = compose.onNodeWithText(context.getString(id), substring = true)

    private fun draftVault(allowWrite: Boolean = false) = object : love.talos.storage.Vault {
        override suspend fun credential() = error("unused")
        override suspend fun save(credential: Credential) = error("unused")
        override suspend fun removeSession(user: String, computer: String, rootKey: String, sidePrefix: String) = error("unused")
        override suspend fun clear() = error("unused")
        override suspend fun read(user: String, computer: String, session: String?) = love.talos.storage.Draft()
        override suspend fun write(user: String, computer: String, session: String?, draft: love.talos.storage.Draft) {
            check(allowWrite)
        }
    }

    private fun showTeam(
        updates: MutableStateFlow<Snapshot>, offlineFirst: Boolean = false,
        interrupt: (String) -> StopOutcome = { error("unused") },
    ): androidx.compose.ui.focus.FocusManager {
        val member = TeamMember(TeamRef("mac", "a"), "小云", "ops", "leader", true, true, false, "kernel", 1, "primary")
        val route = TeamChatRoute(member)
        val gateway = object : WorkspaceTestGateway() {
            override suspend fun interruptRequest(sessionId: String, requestId: String) = interrupt(requestId)
            var firstRead = offlineFirst
            var firstStatus = offlineFirst
            override suspend fun verifyPrimary(member: TeamMember, sessionId: String): Boolean {
                if (!firstRead) return true
                firstRead = false
                throw TalosException(TalosException.Reason.NETWORK)
            }
            override suspend fun agentWork(member: TeamMember) =
                listOf(SessionSummary("task", "Morning orders", 1, true, "kernel"))
            override suspend fun workStatus(member: TeamMember, sessionId: String): Snapshot {
                if (!firstStatus) return updates.value
                firstStatus = false
                throw TalosException(TalosException.Reason.UNAVAILABLE)
            }
            override fun observe(sessionId: String) = updates
            override suspend fun delegationSnapshot(sessionId: String, cancelId: String?) = TeamDelegations(emptyList())
            override suspend fun queuedInputs(sessionId: String) = emptyList<QueuedInput>()
            override suspend fun followUpPolicy(provider: String) = FollowUpPolicy(FollowUpRoute.QUEUE, false)
            override suspend fun sendAgentAdmission(member: TeamMember, text: String, requestId: String) =
                Admission("next", AdmissionStatus.ACCEPTED)
        }
        lateinit var focus: androidx.compose.ui.focus.FocusManager
        compose.setContent {
            focus = androidx.compose.ui.platform.LocalFocusManager.current
            val scope = rememberCoroutineScope()
            val drafts = remember { TeamDrafts(draftVault(allowWrite = true), "user", "mac", scope) }
            TalosTheme {
                Column(Modifier.safeDrawingPadding()) {
                    TeamChat(gateway, route, listOf(member, member.copy(name = "Alex", agentRef = TeamRef("mac", "b"))),
                        "Operations · Mac", {}, drafts, {})
                }
            }
        }
        compose.waitForIdle()
        return focus
    }

    @Test
    fun firstLoadAndWorkDetailsRecoverWithoutManualRetry() {
        val message = Message("a", "turn", false, "Connection restored")
        showTeam(MutableStateFlow(Snapshot(listOf(message), null, false, false, false)), offlineFirst = true)
        label(R.string.worker_retry).assertIsDisplayed()
        compose.mainClock.advanceTimeBy(5200)
        compose.onNodeWithText(message.text).assertIsDisplayed()
        compose.onNodeWithContentDescription(context.getString(R.string.chat_more)).performClick()
        compose.onNodeWithText(context.getString(R.string.team_work)).performClick()
        compose.onNodeWithText("Morning orders").performClick()
        label(R.string.worker_retry).assertIsDisplayed()
        compose.mainClock.advanceTimeBy(5200)
        label(R.string.worker_retry).assertDoesNotExist()
        label(R.string.team_idle).assertIsDisplayed()
    }

    @Test
    fun failedStopKeepsRequestUntilExplicitRetry() {
        val receipt = TeamReceipt("notice", "turn", "order", "handoff", emptyList(), emptyList(), "Checking", null)
        val updates = MutableStateFlow(Snapshot(emptyList(), null, false, false, false,
            completedTurnIds = setOf("turn"), teamReceipts = listOf(receipt)))
        val requests = mutableListOf<String>()
        showTeam(updates) { request ->
            requests.add(request)
            if (requests.size == 1) throw TalosException(TalosException.Reason.NETWORK)
            updates.value = updates.value.copy(teamReceipts = listOf(receipt.copy(kind = "stopped")))
            StopOutcome.CANCELLED
        }
        compose.onNodeWithContentDescription(context.getString(R.string.chat_more)).performClick()
        compose.onNodeWithText(context.getString(R.string.team_collaboration)).performClick()
        fun stop() {
            label(R.string.team_stop_request).performClick()
            compose.onNode(hasText(context.getString(R.string.team_stop_request)) and
                hasClickAction() and hasAnyAncestor(hasAnyDescendant(
                    hasText(context.getString(R.string.team_stop_request_detail, "Checking"))
                ))).performClick()
        }
        stop()
        label(R.string.team_action_failed).assertIsDisplayed()
        compose.mainClock.advanceTimeBy(5200)
        assertEquals(listOf("order"), requests)
        stop()
        label(R.string.team_action_failed).assertDoesNotExist()
        label(R.string.team_stop_request).assertDoesNotExist()
        assertEquals(listOf("order", "order"), requests)
    }

    @Test
    fun handoffAllowsAnotherQuestionAndShowsBothRepliesOnce() {
        val question = Message("q", "order", true, "核对今天的订单，上午 18 单，下午 24 单。")
        val ack = TeamReceipt("ack", "order", "a", "handoff", emptyList(), emptyList(),
            "我正在核对两批订单，稍后把合计发到这里。", null)
        val updates = MutableStateFlow(Snapshot(listOf(question), null, false, false, false,
            completedTurnIds = setOf("order"), teamReceipts = listOf(ack)))
        val focus = showTeam(updates)
        compose.onNodeWithText(checkNotNull(ack.text)).assertIsDisplayed()
        compose.onNodeWithContentDescription(context.getString(R.string.chat_stop)).assertDoesNotExist()
        val text = "怎么称呼你？"
        compose.onNode(hasSetTextAction()).performTextInput(text)
        compose.onNodeWithContentDescription(context.getString(R.string.chat_send)).performClick()
        compose.runOnIdle {
            focus.clearFocus()
            updates.value = updates.value.copy(messages = listOf(question, Message("follow", "next", true, text)),
                completedTurnIds = setOf("order", "next", "return"), teamReceipts = listOf(ack,
                    ack.copy(id = "direct", turnId = "next", requestId = "b", kind = "reply", text = "叫我小云就好。"),
                    ack.copy(id = "result", turnId = "return", kind = "reply",
                        text = "核对完成。上午 18 单，下午 24 单，今天共 42 单。")))
        }
        for (row in updates.value.teamReceipts) {
            compose.onAllNodesWithText(checkNotNull(row.text)).assertCountEquals(1)
        }
        compose.onNodeWithContentDescription(context.getString(R.string.chat_thinking)).assertDoesNotExist()
        compose.onNodeWithContentDescription(context.getString(R.string.chat_stop)).assertDoesNotExist()
    }

    @Test
    fun teamReplyProgressFollowsAdmissionAndServerHistory() {
        val question = "Can we ship the release?"
        val history = listOf(Message("q", "first", true, "How did the tests go?"),
            Message("a", "first", false, "All **33 tests** passed. The release notes are ready."))
        val updates = MutableStateFlow(Snapshot(history, null, false, false, false, completedTurnIds = setOf("first")))
        val focus = showTeam(updates)
        val send = compose.onNodeWithContentDescription(context.getString(R.string.chat_send))
        val stop = compose.onNodeWithContentDescription(context.getString(R.string.chat_stop))
        val thinking = context.getString(R.string.chat_thinking)
        compose.onNode(hasSetTextAction()).performTextInput(question)
        send.performClick()
        compose.onAllNodesWithText(question).assertCountEquals(1)
        compose.onNodeWithContentDescription(thinking).assertIsDisplayed()
        stop.assertDoesNotExist()
        val late = TeamReceipt("receipt", "return", "old", "reply", emptyList(), emptyList(), "Previous result", null)
        compose.runOnIdle {
            updates.value = updates.value.copy(teamReceipts = listOf(late), completedTurnIds = setOf("first", "return"))
        }
        compose.onAllNodesWithText(question).assertCountEquals(1)
        compose.onNodeWithContentDescription(thinking).assertIsDisplayed()
        stop.assertDoesNotExist()
        val active = history + Message("submitted", "next", true, question)
        compose.runOnIdle { updates.value = updates.value.copy(messages = active, activeTurnId = "next") }
        compose.onAllNodesWithText(question).assertCountEquals(1)
        stop.assertIsDisplayed()
        stop.performClick()
        label(R.string.chat_stop_task).assertIsDisplayed()
        label(R.string.chat_cancel).performClick()
        compose.onNode(hasSetTextAction()).performTextReplacement("Also check the changelog")
        stop.assertDoesNotExist()
        send.assertIsEnabled()
        compose.onNode(hasSetTextAction()).performTextClearance()
        compose.runOnIdle { focus.clearFocus() }
        stop.assertIsDisplayed()
        compose.runOnIdle {
            updates.value = updates.value.copy(teamReceipts = emptyList(), messages = active + Message("reply", "next", false, "Ready to ship."),
                activeTurnId = null, completedTurnIds = setOf("first", "next"))
        }
        compose.onNodeWithText("Ready to ship.").assertIsDisplayed()
        compose.onNodeWithContentDescription(thinking).assertDoesNotExist()
        stop.assertDoesNotExist()
        val earlier = List(30) { index ->
            val prompt = index % 2 == 0
            Message("m$index", "older$index", prompt, if (prompt) "Can you check build " + (index / 2 + 1) + "?"
                else "All tests passed. The report is ready.")
        }
        compose.runOnIdle { updates.value = updates.value.copy(messages = earlier + updates.value.messages) }
        compose.onNodeWithText("Ready to ship.").assertIsDisplayed()
        compose.onNode(hasScrollToIndexAction()).performScrollToIndex(14)
        val latest = compose.onNodeWithContentDescription(context.getString(R.string.chat_latest))
        latest.assertIsDisplayed()
        latest.performClick()
        compose.onNodeWithText("Ready to ship.").assertIsDisplayed()
        latest.assertDoesNotExist()
    }

    private var mode: Mode? = null
    private var staged: Attachment? = null
    private fun show(gateway: Gateway) {
        compose.setContent {
            TalosTheme {
                var tool by remember { mutableStateOf<WorkspaceTool?>(null) }
                val section = tool
                if (section == null) WorkspaceLauncher({}, {}) { tool = it }
                else WorkspaceScreen(gateway, "Mac", section, {}, { mode = it }, { file, _, _ -> staged = file }) { tool = null }
            }
        }
    }

    @Test
    fun usagePullRefreshRetriesTheSameComputer() {
        val reads = java.util.concurrent.atomic.AtomicInteger()
        val gateway = object : WorkspaceTestGateway() {
            override suspend fun profileUsage(): ProfileUsage {
                reads.incrementAndGet()
                throw TalosException(TalosException.Reason.UNAVAILABLE)
            }
        }
        compose.setContent {
            PreferencesTheme { PreferencesScreen(gateway, "Desk", "Alex", {}, {}, {}) }
        }
        compose.onNodeWithContentDescription(context.getString(R.string.pref_usage)).performClick()
        label(R.string.pref_failed).assertIsDisplayed()
        val before = reads.get()
        compose.onNode(hasScrollAction()).performTouchInput { swipeDown() }
        compose.waitUntil(3000) { reads.get() > before }
        compose.onNodeWithText("Desk").assertIsDisplayed()
    }

    @Test
    fun teamSearchOpensMemberDirectlyAndOnlyReadsVerifiedPreviews() {
        val lead = TeamMember(TeamRef("mac", "a"), "Nova", "ops", "leader", true, true, false, "kernel", 1, "lead")
        val member = lead.copy(agentRef = TeamRef("mac", "b"), name = "Echo", role = "member", conversationSessionId = "reserved")
        val gateway = object : WorkspaceTestGateway() {
            override suspend fun teams() = listOf(AgentTeam("ops", "mac", "Operations", false))
            override suspend fun teamMembers(teamId: String?) = listOf(member, lead)
            override suspend fun teamMember(id: String) = member.copy(definitionRevision = 2, description = "Old description")
            override suspend fun primaryLastActivity(member: TeamMember, sessionId: String) = 10L.takeIf { sessionId == "lead" }
            override suspend fun waitingForInput(sessionId: String): Boolean {
                assertEquals("lead", sessionId)
                return true
            }
        }
        val vault = draftVault()
        compose.setContent {
            val scope = rememberCoroutineScope()
            val drafts = remember { TeamDrafts(vault, "user", "mac", scope) }
            TalosTheme {
                val second = remember {
                    object : WorkspaceTestGateway() {
                        override suspend fun teams() = listOf(AgentTeam("ops", "pc", "Second team", false))
                        override suspend fun teamMembers(teamId: String?) = listOf(member.copy(
                            agentRef = TeamRef("pc", member.id), conversationSessionId = null, description = "Designer"))
                    }
                }
                val hosts = listOf(
                    TeamSource("mac", "Desk", TeamAccess(gateway, drafts)),
                    TeamSource("pc", "Laptop", TeamAccess(second, remember { TeamDrafts(vault, "user", "pc", scope) })),
                    TeamSource("offline", "Spare", null, online = false),
                )
                TeamsScreen(hosts, true, "  eCho ", {}) { content -> content() }
            }
        }
        label(R.string.team_waiting).assertIsDisplayed()
        label(R.string.team_no_messages).assertIsDisplayed()
        compose.onNodeWithText("Old description").assertDoesNotExist()
        if (android.animation.ValueAnimator.areAnimatorsEnabled()) {
            val reactions = compose.onAllNodesWithContentDescription(context.getString(R.string.avatar_react))
            compose.waitUntil(5000) { reactions.fetchSemanticsNodes().isNotEmpty() }
            reactions[0].performTouchInput { doubleClick() }
            compose.onNodeWithText("Operations").assertIsDisplayed()
        }
        compose.onAllNodesWithText("Echo")[0].performClick()
        compose.onNodeWithText("Operations · Desk").assertIsDisplayed()
        compose.onNodeWithContentDescription(context.getString(R.string.chat_back)).performClick()
        compose.onNodeWithText("Operations").assertIsDisplayed()
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("Designer"))
        compose.onNodeWithText("Designer").performClick()
        compose.onNodeWithText("Second team · Laptop").assertIsDisplayed()
        compose.onNodeWithContentDescription(context.getString(R.string.chat_back)).performClick()
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("Spare"))
        label(R.string.pref_offline).assertIsDisplayed()
    }

    @Test
    fun avatarPreviewIsTemporaryAndEditingUsesTheSharedCatalog() {
        val gateway = object : WorkspaceTestGateway() {}
        val original = TeamDraft("ada", "team")
        var draft by mutableStateOf(original)
        compose.setContent {
            TalosTheme { TeamAvatarEditor(gateway, null, draft) { draft = it } }
        }
        label(R.string.avatar_choose).performClick()
        compose.waitUntil(5000) {
            compose.onAllNodesWithTag("teams.avatar.state.idle").fetchSemanticsNodes().isNotEmpty()
        }
        fun option(name: String) = compose.onNodeWithTag("teams.avatar.$name")
        option("state.thinking").performScrollTo().performClick()
        option("state.thinking").assertIsSelected()
        compose.runOnIdle { assertEquals(original, draft) }
        option("preview").performScrollTo().performClick()
        option("state.idle").assertDoesNotExist()
        option("featured.screen").performScrollTo().performClick()
        option("material.matrix").assertIsSelected()
        option("color.mint").performScrollTo().assertIsSelected()
        option("done").performClick()
        compose.runOnIdle {
            assertEquals(original.copy(shape = "screen", color = "mint", material = "matrix"), draft)
        }
    }

    @Test
    fun gridAndNewAutomationOfferBothModes() {
        show(object : WorkspaceTestGateway() {
            override suspend fun workspaceTasks(ended: Boolean, cursor: String?) = WorkspacePage<WorkspaceTask>(emptyList())
        })
        label(R.string.workspace_more_tools).assert(SemanticsMatcher.keyIsDefined(
            androidx.compose.ui.semantics.SemanticsProperties.Heading))
        label(R.string.workspace_devices).assertIsDisplayed()
        label(R.string.pref_settings).assertIsDisplayed()
        label(R.string.workspace_automation).performClick()
        val add = compose.onNodeWithContentDescription(context.getString(R.string.workspace_create))
        add.performClick()
        label(R.string.workspace_new_goal).performClick()
        compose.runOnIdle { assertEquals(Mode.GOAL, mode) }
        add.performClick()
        label(R.string.workspace_new_loop).performClick()
        compose.runOnIdle { assertEquals(Mode.LOOP, mode) }
    }

    @Test
    fun previewUsesTheSelectedComputerProjectAndFileIdDespiteDuplicateNames() {
        val project = SessionProject("project-id", "Project", "/work/example", 1, true)
        val personal = Attachment("personal-id", "report.txt", "text/plain")
        val scoped = personal.copy(id = "project-file-id", projectId = project.id)
        val reads = mutableListOf<Pair<String, String?>>()
        show(object : WorkspaceTestGateway() {
            override suspend fun projects() = listOf(project)
            override suspend fun allRecent(cursor: String?) = SessionPage(emptyList(), null)
            override suspend fun computerFiles(projectId: String?, cursor: String?) =
                if (cursor == null) AttachmentPage(listOf(personal, scoped.copy(id = "pic", filename = "design.png",
                    mimeType = "image/png")), "next") else AttachmentPage(listOf(scoped), null)
            override suspend fun loadAttachment(file: Attachment, projectId: String?): ByteArray {
                reads += file.id to projectId
                return "Scoped preview".encodeToByteArray()
            }
        })
        label(R.string.workspace_files).performClick()
        label(R.string.workspace_personal).performClick()
        compose.onNodeWithText(project.name).performClick()
        compose.onNodeWithText("design.png").assertIsDisplayed()
        compose.onNodeWithContentDescription(context.getString(R.string.workspace_all)).performClick()
        label(R.string.workspace_documents).performClick()
        compose.onNodeWithText("design.png").assertDoesNotExist()
        compose.onNode(hasSetTextAction()).performTextReplacement("TEXT/PLAIN")
        compose.onNodeWithText(scoped.filename).performClick()
        compose.onNodeWithText("Scoped preview").assertIsDisplayed()
        compose.runOnIdle { assertEquals(listOf(scoped.id to project.id), reads) }
        label(R.string.workspace_insert).performClick()
        label(R.string.chat_new).assertDoesNotExist()
        compose.onNodeWithText(project.directory).performClick()
        compose.runOnIdle { assertEquals(scoped, staged) }
    }

    @Test
    fun pluginSearchIsLocalAndSelectionUsesTheInvocationName() {
        var reads = 0
        var selected: String? = null
        val gateway = object : WorkspaceGateway {
            override suspend fun pluginSkills(): List<PluginSkill> {
                reads++
                return listOf(PluginSkill("report", "生成报告", "Compose a report"))
            }
        }
        compose.setContent {
            TalosTheme { WorkspacePluginPicker(gateway, { selected = it }, {}) }
        }
        val search = compose.onNode(hasSetTextAction())
        search.performTextReplacement("missing")
        label(R.string.workspace_no_matches).assertIsDisplayed()
        search.performTextReplacement("报告")
        compose.onNodeWithText("生成报告").performClick()
        compose.runOnIdle {
            assertEquals("report", selected)
            assertEquals(1, reads)
        }
    }

    @Test
    fun deniedAndFailedMemoryReadsRecoverWithoutShowingAnEmptyListUntilSuccess() {
        var reads = 0
        show(object : WorkspaceTestGateway() {
            override suspend fun memories(filter: MemoryFilter, cursor: String?): WorkspacePage<WorkspaceMemory> {
                return when (++reads) {
                    1 -> throw TalosException(TalosException.Reason.FORBIDDEN)
                    2 -> throw TalosException(TalosException.Reason.NETWORK)
                    else -> WorkspacePage(emptyList())
                }
            }
        })
        label(R.string.workspace_memories).performClick()
        label(R.string.workspace_empty).assertDoesNotExist()
        label(R.string.workspace_forbidden).assertIsDisplayed().performClick()
        label(R.string.workspace_empty).assertDoesNotExist()
        label(R.string.workspace_error).assertIsDisplayed().performClick()
        label(R.string.workspace_empty).assertIsDisplayed()
        compose.runOnIdle { assertEquals(3, reads) }
    }

    @Test
    fun cancellingLoopStopDoesNotWriteAndLostReceiptReloadsWithoutRepeating() {
        val loop = ModeTask("session", "loop", Mode.LOOP, "Review", intervalMinutes = 10)
        val writes = mutableListOf<Pair<ModeTask, ModeAction>>()
        show(object : WorkspaceTestGateway() {
            override suspend fun workspaceTasks(ended: Boolean, cursor: String?) =
                WorkspacePage(if (writes.isEmpty()) listOf(WorkspaceTask(loop, "active")) else emptyList())
            override suspend fun controlMode(task: ModeTask, action: ModeAction): ModeSnapshot {
                writes += task to action
                throw TalosException(TalosException.Reason.NETWORK)
            }
        })
        label(R.string.workspace_automation).performClick()
        label(R.string.loop_stop).performClick()
        label(R.string.workspace_cancel).performClick()
        compose.runOnIdle { assertEquals(0, writes.size) }
        label(R.string.loop_stop).performClick()
        label(R.string.workspace_confirm).performClick()
        label(R.string.workspace_unconfirmed).assertIsDisplayed()
        label(R.string.workspace_no_tasks).assertIsDisplayed()
        label(R.string.loop_stop).assertDoesNotExist()
        compose.runOnIdle { assertEquals(listOf(loop to ModeAction.STOP), writes) }
    }
}

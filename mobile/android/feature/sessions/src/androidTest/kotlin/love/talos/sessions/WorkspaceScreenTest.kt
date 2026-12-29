package love.talos.sessions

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

    private fun show(gateway: Gateway) {
        compose.setContent { TalosTheme { WorkspaceScreen(gateway, "Mac", {}, {}, {}) } }
    }

    @Test
    fun previewUsesTheSelectedComputerProjectAndFileIdDespiteDuplicateNames() {
        val project = SessionProject("project-id", "Project", "/work/example", 1, true)
        val personal = Attachment("personal-id", "report.txt", "text/plain")
        val scoped = personal.copy(id = "project-file-id", projectId = project.id)
        val reads = mutableListOf<Pair<String, String?>>()
        show(object : WorkspaceTestGateway() {
            override suspend fun projects() = listOf(project)
            override suspend fun computerFiles(projectId: String?, cursor: String?) =
                AttachmentPage(listOf(personal, scoped), null)
            override suspend fun loadAttachment(file: Attachment, projectId: String?): ByteArray {
                reads += file.id to projectId
                return "Scoped preview".encodeToByteArray()
            }
        })
        label(R.string.workspace_files).performClick()
        compose.onNodeWithText(project.name).performScrollTo().performClick()
        compose.onNodeWithText(project.directory).assertIsDisplayed()
        compose.onNodeWithText(scoped.filename).performClick()
        compose.onNodeWithText("Scoped preview").assertIsDisplayed()
        compose.runOnIdle { assertEquals(listOf(scoped.id to project.id), reads) }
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

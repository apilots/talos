package love.talos.android

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.*
import love.talos.account.AccountComputer
import love.talos.home.ProjectError
import love.talos.sessions.WorkspaceTool
import love.talos.sdk.*
import org.junit.Assert.*
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ProjectWorkspaceTest {
    private val notes = SessionProject("p", "Notes", "/Notes", 4, true)
    private val row = SessionSummary("s", "Plan", 1, false, "kernel", notes.id)
    private val ordinary = row.copy(id = "other", projectId = null)
    private val base = TestGateway()
    private val vault = MemoryVault()
    private val file = Attachment("report", "report.md", "text/markdown", 12, notes.id)
    private var folderReadable = true
    private val directories = mutableListOf<String?>()
    private var historyVersion = 1L
    private val gateway = object : Gateway by base {
        override suspend fun snapshot(sessionId: String) = Snapshot(
            listOf(Message("note", "t", false, "Secret", isNotice = true)), null, false, false, false,
            historyGeneration = 1, olderCursor = "before",
        )
        override suspend fun olderHistory(sessionId: String, cursor: String): Snapshot {
            assertEquals("before", cursor)
            return Snapshot(listOf(Message("old", "turn", true, "Earlier note")), null, false, false, false,
                historyGeneration = historyVersion)
        }
        override suspend fun attachment(fileId: String, projectId: String?) = file
        override suspend fun workspaceSession(id: String) = row
        override suspend fun renameProject(projectId: String, name: String) = notes.copy(name = name)
        override suspend fun projects() = listOf(notes.copy(id = "q", directory = "/Other", sessionCount = 1), notes)
        override suspend fun allRecent(cursor: String?) = SessionPage(listOf(ordinary, row), null)
        override suspend fun projectSessions(projectId: String, cursor: String?): SessionPage {
            assertEquals(notes.id, projectId)
            return SessionPage(listOf(row), null)
        }
        override suspend fun directory(path: String?): ProjectDirectory {
            directories += path
            if (!folderReadable) throw TalosException(TalosException.Reason.FORBIDDEN)
            return ProjectDirectory(checkNotNull(path).trimEnd('/'), "/", emptyList())
        }
        override suspend fun createProject(name: String, directory: String) = SessionProject("new", name, directory, 0, true)
    }
    private fun TestScope.workspace() = Workspace(
        backgroundScope, gateway, vault, "user", AccountComputer("mac", "Mac", true),
    ) { fail() }.also { runCurrent() }

    @Test fun historySearchReadsOlderTextButSkipsNoticesAndRejectsChangedGenerations() = runTest {
        val workspace = workspace()
        assertTrue(workspace.containsMessage("s", "EARLIER"))
        assertFalse(workspace.containsMessage("s", "Secret"))
        historyVersion++
        try {
            workspace.containsMessage("s", "Earlier")
            fail()
        } catch (error: TalosException) {
            assertEquals(TalosException.Reason.INVALID_RESPONSE, error.reason)
        }
    }

    @Test fun combinedToolsPreserveTheTeamTabAndResolveOnlyTheRequestedComputer() = runTest {
        val workspace = workspace()
        val routes = SessionRoutes("other").apply { combined = true; teamTab = true }
        routes.selectTool(workspace, WorkspaceTool.DEVICES)
        assertEquals(Choose.Directory, routes.choice)
        routes.choose(null)
        routes.selectTool(workspace, WorkspaceTool.PROJECTS)
        assertEquals(Choose.Tool(WorkspaceTool.PROJECTS), routes.choice)
        routes.request("other")
        routes.connected(workspace)
        assertFalse(workspace.projects.value.catalog)
        routes.request("mac")
        routes.connected(workspace)
        runCurrent()
        assertTrue(workspace.projects.value.catalog)
        assertEquals("mac", routes.selected)
        assertNull(routes.choice)
        workspace.leaveProject()
        routes.connected(workspace)
        assertFalse(workspace.projects.value.catalog)
        assertTrue(routes.teamTab)
        assertTrue(routes.combined)
        routes.selectTool(workspace, WorkspaceTool.FILES)
        routes.request("mac")
        routes.connected(workspace)
        assertEquals(WorkspaceTool.FILES, routes.tool)
        routes.home()
        assertTrue(routes.teamTab)
        assertNull(routes.tool)
        routes.choose(Choose.Chat)
        routes.request("mac")
        routes.choose(null)
        routes.connected(workspace)
        assertNull(workspace.chat.value)
        routes.choose(Choose.Chat)
        routes.request("mac")
        routes.connected(workspace)
        assertNotNull(workspace.chat.value)
        workspace.close()
    }

    @Test fun projectNavigationRestoresTheCatalogAndKeepsRecentChatsScoped() = runTest {
        val workspace = workspace()
        assertEquals(notes, workspace.projects.value.rows.first())
        assertTrue(directories.isEmpty())
        workspace.showProjects()
        runCurrent()
        workspace.openProject(notes)
        runCurrent()
        assertEquals(listOf(notes.directory), directories)
        assertEquals(listOf(row), workspace.list.value.rows)
        workspace.open(ordinary)
        assertNull(workspace.chat.value)
        workspace.open()
        runCurrent()
        val fresh = checkNotNull(workspace.chat.value)
        assertEquals(notes, fresh.project)
        fresh.edit("new")
        fresh.send()
        runCurrent()
        assertEquals(notes.id, base.sentProject)
        workspace.back()
        runCurrent()
        workspace.open(row)
        runCurrent()
        val existing = checkNotNull(workspace.chat.value)
        existing.edit("continue")
        existing.send()
        runCurrent()
        assertEquals(row.id, base.requests.last().first)
        workspace.back()
        runCurrent()
        workspace.leaveProject()
        assertTrue(workspace.projects.value.catalog)
        workspace.leaveProject()
        runCurrent()
        assertEquals(listOf(ordinary, row), workspace.list.value.rows)
        workspace.open(row)
        assertEquals(notes, workspace.chat.value?.project)
        workspace.close()
    }

    @Test fun renameFromDetailAndReturnFromGlobalSearchWithoutChangingScope() = runTest {
        val workspace = workspace()
        workspace.openProject(notes)
        runCurrent()
        workspace.editProject(notes)
        workspace.saveProject("Release", notes.directory)
        runCurrent()
        assertEquals("Release", workspace.projects.value.opened?.name)
        workspace.searchAllChats()
        runCurrent()
        assertEquals(listOf(ordinary, row), workspace.list.value.rows)
        workspace.open(ordinary)
        assertNull(workspace.chat.value?.project)
        assertEquals(ordinary, workspace.chat.value?.row)
        workspace.back()
        runCurrent()
        workspace.leaveProject()
        runCurrent()
        assertEquals(notes.id, workspace.projects.value.opened?.id)
        assertEquals(listOf(row), workspace.list.value.rows)
        workspace.showProjects()
        runCurrent()
        assertTrue(workspace.projects.value.catalog)
        assertNull(workspace.projects.value.opened)
    }

    @Test fun automationPrefillsOnlyTheRequestedModeWithoutSendingOrOverwritingPendingWork() = runTest {
        val workspace = workspace()
        vault.write("user", "mac", null, love.talos.storage.Draft("Review", mode = Mode.LOOP))
        workspace.newAutomation(Mode.GOAL)
        runCurrent()
        val chat = checkNotNull(workspace.chat.value)
        assertEquals(Mode.GOAL, chat.chat.value.mode)
        assertEquals("Review", chat.chat.value.draft)
        workspace.back()
        runCurrent()
        vault.write("user", "mac", null, love.talos.storage.Draft("Pending", "request", "session"))
        workspace.newAutomation(Mode.LOOP)
        runCurrent()
        assertEquals("Pending", workspace.chat.value?.chat?.value?.pending)
        assertNull(workspace.chat.value?.chat?.value?.mode)
        assertTrue(base.requests.isEmpty())
    }

    @Test fun insertValidatesScopeKeepsDraftAndNeverSends() = runTest {
        val workspace = workspace()
        val key = conversationKey(notes.id, row.id)
        vault.write("user", "mac", key, love.talos.storage.Draft("Draft"))
        assertTrue(runCatching { workspace.insertFile(file, ordinary, null) }.isFailure)
        assertTrue(runCatching { workspace.insertFile(file.copy(id = "moved"), row, notes) }.isFailure)
        assertTrue(runCatching { workspace.insertFile(file, row.copy(id = "other"), notes) }.isFailure)
        assertNull(workspace.chat.value)
        repeat(2) {
            workspace.insertFile(file, row, notes)
            runCurrent()
            val value = checkNotNull(workspace.chat.value).chat.value
            assertEquals(listOf(file), value.files)
            assertEquals("Draft", value.draft)
            workspace.back()
            runCurrent()
        }
        vault.write("user", "mac", key, love.talos.storage.Draft("Pending", "request", row.id))
        assertTrue(runCatching { workspace.insertFile(file, row, notes) }.isFailure)
        assertTrue(vault.read("user", "mac", key).files.isEmpty())
        assertTrue(base.requests.isEmpty())
    }

    @Test fun unreadableFoldersPreventCreationButKeepExistingHistory() = runTest {
        val workspace = workspace()
        folderReadable = false
        workspace.openProject(notes)
        runCurrent()
        workspace.open()
        assertNull(workspace.chat.value)
        workspace.open(row)
        assertEquals(row, workspace.chat.value?.row)
        workspace.close()
    }

    @Test fun addingAFolderChecksCanonicalDuplicatesAndDefaultsToItsLeafName() = runTest {
        val workspace = workspace()
        workspace.showProjects()
        runCurrent()
        workspace.editProject(null)
        workspace.saveProject("", "/Notes/")
        runCurrent()
        assertEquals(ProjectError.DUPLICATE, workspace.projects.value.editor?.error)
        workspace.saveProject("", " /Work/New/ ")
        runCurrent()
        val state = workspace.projects.value
        assertNull(state.editor)
        assertEquals(SessionProject("new", "New", "/Work/New", 0, true), state.rows.last())
        workspace.close()
    }

    @Test fun eachVerifiedComputerOwnsItsOwnRowsAndCursor() = runTest {
        val remote = object : Gateway by base {
            override val preferencesNodeId = "second"
            override suspend fun allRecent(cursor: String?) = if (cursor == null) {
                SessionPage(listOf(ordinary.copy(title = "Remote", hasActiveTurn = true)), "next")
            } else SessionPage(listOf(row.copy(id = "next")), null)
            override suspend fun waitingForInput(sessionId: String) = true
        }
        val local = object : Gateway by gateway {
            override suspend fun preferencesFor(computer: Computer) = remote
        }
        val root = Workspace(backgroundScope, local, MemoryVault(), "user", AccountComputer("mac", "Mac", true)) { fail() }
        val other = root.peer(AccountComputer("second", "Mac", true))
        runCurrent()
        assertTrue(other.list.value.rows.single().waitingForInput)
        root.open(other.list.value.rows.single())
        assertNull(root.chat.value)
        other.more()
        runCurrent()
        assertEquals(listOf("Remote", "Plan"), other.list.value.rows.map { it.title })
        assertEquals(listOf(ordinary, row), root.list.value.rows)
        assertNull(other.list.value.cursor)
        val mismatch = runCatching { root.peer(AccountComputer("unrelated", "Mac", true)) }.exceptionOrNull()
        assertEquals(TalosException.Reason.FORBIDDEN, (mismatch as TalosException).reason)
        root.retainPeers(emptySet())
        other.open()
        assertNull(other.chat.value)
        root.close()
    }
}

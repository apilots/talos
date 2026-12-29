package love.talos.android

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.*
import love.talos.account.AccountComputer
import love.talos.home.ProjectError
import love.talos.sdk.*
import org.junit.Assert.*
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ProjectWorkspaceTest {
    private val notes = SessionProject("p", "Notes", "/Notes", 4, true)
    private val row = SessionSummary("s", "Plan", 1, false, "kernel", notes.id)
    private val ordinary = row.copy(id = "other", projectId = null)
    private val base = TestGateway()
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
        backgroundScope, gateway, MemoryVault(), "user", AccountComputer("mac", "Mac", true),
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

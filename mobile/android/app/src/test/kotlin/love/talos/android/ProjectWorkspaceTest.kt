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
    private val gateway = object : Gateway by base {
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
}

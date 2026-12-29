package love.talos.home

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.SessionProject
import love.talos.sdk.SessionSummary
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class HomeScreenTest {
    @get:Rule val compose = createComposeRule()

    private val running = SessionSummary("1", "First", System.currentTimeMillis(), true, "kernel")
    private val next = running.copy(id = "2", title = "Second", hasActiveTurn = false)
    private var sessions by mutableStateOf(listOf(running))
    private var failed by mutableStateOf(false)
    private var opened: SessionSummary? = null
    private var logoutCount = 0

    private fun label(id: Int) = InstrumentationRegistry.getInstrumentation().targetContext.getString(id)

    private var projects by mutableStateOf(ProjectState())
    private val actions = object : ProjectActions {
        override fun showProjects() { projects = projects.copy(catalog = true) }
        override fun openProject(project: SessionProject) { projects = projects.copy(opened = project) }
        override fun leaveProject() { projects = projects.copy(opened = null) }
        override fun editProject(project: SessionProject?) = error("unused")
        override fun cancelEdit() = error("unused")
        override fun saveProject(name: String, path: String) = error("unused")
        override suspend fun browse(path: String?) = error("unused")
    }

    private val browse = HomeBrowseState()
    private var inDetail by mutableStateOf(false)

    private fun showHome() {
        compose.setContent {
            if (!inDetail) HomeScreen(
                browse = browse,
                username = "Alex",
                computer = "Laptop",
                sessions = sessions,
                loading = false,
                failed = failed,
                hasMore = sessions.size == 1,
                onComputers = {},
                onLogout = { logoutCount++ },
                onRefresh = { failed = false },
                onMore = { sessions = sessions + next },
                onOpen = { opened = it },
                onNew = {},
                projects = projects,
                actions = actions,
            )
        }
    }

    @Test
    fun homeSectionsAreOrderedAndCollapseIndependently() {
        projects = ProjectState(rows = listOf(SessionProject("p", "Notes", "/notes", 1, available = true)))
        sessions = listOf(running, next.copy(pinned = true, projectId = "p"))
        showHome()
        val pin = compose.onNodeWithText(label(R.string.nav_pinned))
        val project = compose.onNodeWithText(label(R.string.project_list))
        val recent = compose.onNodeWithText(label(R.string.home_recent))
        val tops = listOf(pin, project, recent).map { it.fetchSemanticsNode().boundsInRoot.top }
        assertEquals(tops.sorted(), tops)
        pin.performClick()
        compose.onNodeWithText(next.title).assertDoesNotExist()
        compose.onNodeWithText("Notes").assertIsDisplayed()
        compose.onNodeWithText(running.title).assertIsDisplayed()
        project.performClick()
        recent.performClick()
        compose.onNodeWithText("Notes").assertDoesNotExist()
        compose.onNodeWithText(running.title).assertDoesNotExist()
        pin.performClick()
        compose.onNodeWithText(next.title).performClick()
        compose.runOnIdle { assertEquals(next.id, opened?.id) }
        recent.performClick()
        compose.onNodeWithContentDescription(label(R.string.home_active)).assertIsDisplayed()
        compose.runOnIdle { sessions = listOf(running.copy(waitingForInput = true)) }
        compose.onNodeWithContentDescription(label(R.string.home_active)).assertDoesNotExist()
        compose.onNodeWithText(label(R.string.home_waiting)).assertIsDisplayed()
    }

    @Test
    fun returningFromDetailRestoresSearchAndFilter() {
        sessions = listOf(running, next)
        showHome()
        compose.onNodeWithContentDescription(label(R.string.home_search)).performClick()
        compose.onNode(hasSetTextAction()).performTextInput("First")
        compose.runOnIdle { browse.filter = HomeFilter.ACTIVE }
        compose.onNode(hasText("First") and !hasSetTextAction()).assertIsDisplayed()
        compose.runOnIdle { inDetail = true }
        compose.onNode(hasSetTextAction()).assertDoesNotExist()
        compose.runOnIdle { inDetail = false }
        compose.onNode(hasSetTextAction()).assertTextContains("First")
        compose.onAllNodesWithText(label(R.string.home_active)).assertCountEquals(2)
        compose.onNodeWithText("Second").assertDoesNotExist()
    }

    @Test
    fun catalogSearchFindsDirectoriesBeyondTheThreeShortcuts() {
        projects = ProjectState(rows = (1..4).map {
            SessionProject("p$it", "Project $it", "/Folder$it", 5 - it, available = it != 4)
        })
        showHome()
        compose.onNodeWithText("Project 3").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Project 4").assertDoesNotExist()
        compose.onNodeWithText(label(R.string.project_all)).performScrollTo().performClick()
        compose.onNode(hasSetTextAction()).performTextInput("folder4")
        compose.onNodeWithText("Project 3").assertDoesNotExist()
        compose.onNodeWithText("Project 4").performClick()
        compose.onNodeWithText(label(R.string.project_check)).assertIsDisplayed()
        compose.onNodeWithText(running.title).performClick()
        compose.runOnIdle { assertEquals(running, opened) }
    }

    @Test
    fun searchIncludesNewPagesAndOpensTheMatchingSession() {
        showHome()
        compose.onNodeWithContentDescription(label(R.string.home_active)).assertIsDisplayed()
        compose.onNodeWithContentDescription(label(R.string.home_search)).performClick()
        compose.onNode(hasSetTextAction()).performTextInput("SECOND")
        compose.onNodeWithText(label(R.string.home_no_matches)).assertIsDisplayed()
        compose.onNodeWithText(label(R.string.home_more)).performScrollTo().performClick()
        compose.onNodeWithText(running.title).assertDoesNotExist()
        compose.onNodeWithText(next.title).performClick()
        compose.runOnIdle { assertEquals(next, opened) }
    }

    @Test
    fun retryKeepsExistingRowsAndSignOutRequiresConfirmation() {
        failed = true
        showHome()
        compose.onNodeWithText(running.title).assertIsDisplayed()
        compose.onNodeWithText(label(R.string.home_retry)).performClick()
        compose.onNodeWithText(label(R.string.home_failed)).assertDoesNotExist()
        val account = compose.onNodeWithContentDescription(label(R.string.home_account))
        account.performClick()
        compose.onNodeWithText("Alex").assertIsDisplayed()
        compose.onNodeWithText(label(R.string.home_cancel)).performClick()
        compose.runOnIdle { assertEquals(0, logoutCount) }
        account.performClick()
        compose.onNodeWithText(label(R.string.home_logout)).performClick()
        compose.runOnIdle { assertEquals(1, logoutCount) }
    }
}

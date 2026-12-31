package love.talos.sessions

import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.*
import love.talos.ui.TalosTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class SessionPreviewTest {
    @get:Rule val compose = createComposeRule()
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private fun label(id: Int) = compose.onNodeWithText(context.getString(id))

    private val session = SessionSummary("review", "Review Android build", 0, false, "kernel", projectId = "p")
    private var loads = 0
    private var refreshes = 0
    private val gateway = object : WorkspaceTestGateway() {
        var pinned = false
        var saved = session.title
        override suspend fun sessionActions(sessionId: String, projectId: String?): SessionActionState {
            assertEquals(session.id, sessionId)
            assertEquals(session.projectId, projectId)
            return SessionActionState(saved, pinned, false)
        }

        override suspend fun setPinned(sessionId: String, pinned: Boolean) {
            assertEquals(session.id, sessionId)
            this.pinned = pinned
        }

        override suspend fun renameSession(sessionId: String, title: String, projectId: String?): String {
            assertEquals(session.id, sessionId)
            assertEquals(session.projectId, projectId)
            saved = title
            return saved
        }

        override suspend fun snapshot(sessionId: String): Snapshot {
            assertEquals(session.id, sessionId)
            loads++
            return Snapshot(listOf(
                Message("0", "a", true, "Older message"),
                Message("1", "a", false, "The build finished. All **33 tests** passed on the emulator."),
                Message("2", "b", true, "What about the session list?"),
                Message("3", "b", false, "System notice", isNotice = true),
                Message("4", "b", false, "Running sessions now show a small spinner on the right. Sessions waiting for input still show **Needs input**."),
            ), null, false, false, false)
        }
    }

    private fun show() {
        compose.setContent {
            var visible by remember { mutableStateOf(true) }
            TalosTheme {
                if (visible) SessionPreview(gateway, session, "Mac", { refreshes++ }) { visible = false }
            }
        }
    }

    @Test fun previewLoadsOnceAndOnlyOffersQuickActions() {
        show()
        compose.onNodeWithText("What about the session list?").assertIsDisplayed()
        compose.onNodeWithText("Older message").assertDoesNotExist()
        compose.onNodeWithText("System notice").assertDoesNotExist()
        label(R.string.session_delete).assertDoesNotExist()
        label(R.string.chat_new).assertDoesNotExist()
        label(R.string.session_copy_id).assertIsDisplayed()
        label(R.string.session_pin).performClick()
        compose.runOnIdle {
            assertEquals(1, loads)
            assertEquals(true, gateway.pinned)
            assertEquals(1, refreshes)
        }
        label(R.string.session_pin).assertDoesNotExist()
    }

    @Test fun renameUsesOriginalProjectAndRefreshesAfterSuccess() {
        show()
        label(R.string.session_rename).performClick()
        label(R.string.session_copy_id).assertDoesNotExist()
        compose.onNode(hasSetTextAction()).performTextReplacement("New title")
        label(R.string.session_save).performClick()
        compose.runOnIdle {
            assertEquals("New title", gateway.saved)
            assertEquals(1, refreshes)
        }
    }
}

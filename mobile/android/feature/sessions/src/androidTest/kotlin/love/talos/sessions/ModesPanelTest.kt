package love.talos.sessions

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.Mode
import love.talos.sdk.ModeAction
import love.talos.sdk.ModeSnapshot
import love.talos.sdk.ModeTask
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class ModesPanelTest {
    @get:Rule val compose = createComposeRule()
    private fun label(id: Int) = InstrumentationRegistry.getInstrumentation().targetContext.getString(id)

    @Test
    fun changingTheSelectedTaskResetsConfirmationAndEmptySnapshotsCloseTheSheet() {
        val task = ModeTask("s", "a", Mode.LOOP, "Check CI")
        var snapshot by mutableStateOf(ModeSnapshot("s", listOf(task)))
        val actions = mutableListOf<Pair<ModeTask, ModeAction>>()
        compose.setContent {
            ModesPanel(snapshot, false, { item, action -> actions += item to action }, {})
        }
        compose.onNodeWithText(label(R.string.loop_stop)).performClick()
        compose.onNodeWithText(label(R.string.loop_confirm)).assertExists()
        val updated = task.copy(text = "Review builds")
        compose.runOnIdle { snapshot = ModeSnapshot("s", listOf(updated)) }
        compose.onNodeWithText(label(R.string.loop_confirm)).assertDoesNotExist()
        compose.onNodeWithText(label(R.string.loop_stop)).performClick()
        compose.onNodeWithText(label(R.string.loop_stop)).performClick()
        compose.runOnIdle {
            assertEquals(listOf(updated to ModeAction.STOP), actions)
            snapshot = ModeSnapshot("s")
        }
        compose.onNodeWithText("Review builds").assertDoesNotExist()
    }
}

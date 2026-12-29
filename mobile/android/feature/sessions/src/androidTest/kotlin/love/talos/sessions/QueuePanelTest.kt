package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.unit.dp
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.Message
import love.talos.sdk.Steering
import love.talos.sdk.QueueAction
import love.talos.sdk.QueuedInput
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class QueuePanelTest {
    @get:Rule val compose = createComposeRule()

    private fun label(id: Int) = InstrumentationRegistry.getInstrumentation().targetContext.getString(id)

    private fun showAtComposer(content: @Composable () -> Unit) {
        compose.setContent {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.BottomCenter) {
                Box(Modifier.size(112.dp, 44.dp)) { content() }
            }
        }
        compose.onNodeWithText(label(R.string.queue_panel_close)).assertDoesNotExist()
    }

    @Test
    fun staleEditorCannotOverwriteAnotherClientsMessage() {
        val queue = mutableStateOf(listOf(QueuedInput("a", "first")))
        showAtComposer {
            QueuePanel(queue.value, true, false, true, null, null, {}) { _, _ -> error("Unexpected mutation") }
        }
        compose.onNodeWithText("first").performClick()
        compose.onNodeWithContentDescription(label(R.string.queue_panel_edit)).performClick()
        compose.onNode(hasSetTextAction()).performTextReplacement("edited")
        compose.onNodeWithText(label(R.string.queue_panel_save)).assertIsEnabled()
        compose.runOnIdle { queue.value = listOf(QueuedInput("a", "external edit")) }
        compose.onNodeWithText(label(R.string.queue_panel_changed)).assertIsDisplayed()
        compose.onNodeWithText(label(R.string.queue_panel_save)).assertIsNotEnabled()
    }

    @Test
    fun actionsTargetTheSelectedMessageAndActiveTurn() {
        val first = QueuedInput("a", "first")
        val second = QueuedInput("b", "second", false)
        var action: Pair<QueuedInput, QueueAction>? = null
        showAtComposer {
            QueuePanel(listOf(first, second), true, false, false, "active", null, {}) { item, change ->
                action = item to change
            }
        }
        val secondRow = compose.onNodeWithText("second")
        secondRow.performClick()
        compose.onAllNodes(isPopup()).assertCountEquals(1)
        val edit = compose.onNodeWithContentDescription(label(R.string.queue_panel_edit))
        edit.assertHasClickAction().assert(SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Button))
        val bounds = edit.getUnclippedBoundsInRoot()
        val row = secondRow.getUnclippedBoundsInRoot()
        assertTrue(bounds.top >= row.bottom && (bounds.bottom - bounds.top) <= 44.dp)
        assertTrue(bounds.left > row.left)
        compose.onNodeWithText("first").performClick()
        compose.onNodeWithContentDescription(label(R.string.queue_panel_up)).assertDoesNotExist()
        secondRow.performClick()
        compose.onNodeWithContentDescription(label(R.string.queue_panel_steer)).assertDoesNotExist()
        compose.onNodeWithContentDescription(label(R.string.queue_panel_up)).performClick()
        compose.runOnIdle { assertEquals(second to QueueAction.Swap(first), action) }
        compose.onNodeWithText("first").performClick()
        compose.onNodeWithContentDescription(label(R.string.queue_panel_steer)).performClick()
        compose.runOnIdle { assertEquals(first to QueueAction.Steer("active"), action) }
    }

    @Test
    fun steeringCannotInterruptTheParentTurn() {
        val message = Message("row", "t", true, "first", steering = Steering("a", false))
        var withdrawn: Message? = null
        val busy = mutableStateOf(false)
        compose.setContent {
            SteeringIndicator(message, busy.value) {
                withdrawn = it
                busy.value = true
            }
        }
        val actions = label(R.string.steer_actions).format("first")
        compose.onNodeWithContentDescription(actions).performClick()
        compose.onNodeWithText(label(R.string.steer_cancel)).performClick()
        compose.runOnIdle { assertEquals(message, withdrawn) }
        compose.onNodeWithContentDescription(actions).assertIsNotEnabled()
        compose.onNodeWithText(label(R.string.steer_withdrawing)).assertIsDisplayed()
    }
}

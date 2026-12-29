package love.talos.sessions

import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.*
import org.junit.Rule
import org.junit.Test

class TranscriptTest {
    @get:Rule val compose = createComposeRule()

    private fun label(id: Int) = InstrumentationRegistry.getInstrumentation().targetContext.getString(id)

    @Test
    fun reasoningStartsClosedAndCompletionCollapsesOnlyTheProcess() {
        val activity = TurnActivity(listOf(ActivityItem.Reasoning("Review", true)), Outcome.RUNNING)
        val message = mutableStateOf(Message("m", "t", false, "", activity = activity))
        compose.setContent {
            Transcript(listOf(message.value), "kernel", null, false, { error("Unexpected download") },
                { error("Unexpected metadata request") })
        }
        compose.onNodeWithText("Review").assertDoesNotExist()
        compose.onNodeWithText(label(R.string.execution_thinking)).performClick()
        compose.onNodeWithText("Review").assertIsDisplayed()
        compose.runOnIdle {
            message.value = message.value.copy(
                text = "**Answer**\n\n```kotlin\nprintln(42)\n```",
                activity = TurnActivity(listOf(ActivityItem.Reasoning("Review", false)), Outcome.COMPLETED),
            )
        }
        compose.onNodeWithText("Review").assertDoesNotExist()
        compose.onNodeWithText(label(R.string.execution_thought)).assertDoesNotExist()
        compose.onNodeWithText("Answer").assertIsDisplayed()
        compose.onNodeWithText("println(42)").assertIsDisplayed()
        compose.onNodeWithContentDescription(label(R.string.execution_copy_code)).assertIsDisplayed()
        compose.onNodeWithText(label(R.string.execution_done)).performClick()
        compose.onNodeWithText(label(R.string.execution_thought)).performClick()
        compose.onNodeWithText("Review").assertIsDisplayed()
    }
}

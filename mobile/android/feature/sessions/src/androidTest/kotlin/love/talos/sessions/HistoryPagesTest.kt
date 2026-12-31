package love.talos.sessions

import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.Message
import org.junit.Rule
import org.junit.Test

class HistoryPagesTest {
    @get:Rule val compose = createComposeRule()

    @Test fun retryingAnEarlierPageKeepsTheLiveTail() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val retry = context.getString(R.string.worker_retry)
        val earlier = context.getString(R.string.worker_earlier)
        val stage = mutableStateOf(0)
        val latest = Message("new", "current", true, "Latest")
        val previous = Message("old", "previous", true, "Previous")
        compose.setContent {
            val rows = if (stage.value == 2) listOf(previous, latest) else listOf(latest)
            Transcript(rows, "kernel", null, false, { error("Unexpected download") },
                { error("Unexpected metadata request") },
                onOlder = if (stage.value == 2) null else ({ stage.value++ }),
                olderFailed = stage.value == 1)
        }
        compose.onNodeWithText(earlier).assertIsDisplayed().performClick()
        compose.onNodeWithText(retry).assertIsDisplayed().performClick()
        compose.onNodeWithText("Previous").assertIsDisplayed()
        compose.onNodeWithText("Latest").assertIsDisplayed()
        compose.onNodeWithText(earlier).assertDoesNotExist()
        compose.onNodeWithText(retry).assertDoesNotExist()
    }
}

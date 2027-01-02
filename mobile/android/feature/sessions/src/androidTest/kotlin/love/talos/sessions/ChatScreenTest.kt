package love.talos.sessions

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.Message
import love.talos.sdk.Snapshot
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class ChatScreenTest {
    @get:Rule val compose = createComposeRule()

    private var draft by mutableStateOf("")
    private var sending by mutableStateOf(false)
    private var stopping by mutableStateOf(false)
    private var offline by mutableStateOf(false)
    private var loading by mutableStateOf(false)
    private var snapshot by mutableStateOf<Snapshot?>(null)
    private val sent = mutableListOf<String>()
    private var stops = 0
    private var retries = 0

    private fun label(id: Int) = InstrumentationRegistry.getInstrumentation().targetContext.getString(id)

    @Test
    fun lockedEffortRemainsSelectedUntilServerReadback() {
        val model = love.talos.sdk.ProviderModel("demo", "id", "Model", listOf("low", "medium", "high", "xhigh", "max"),
            defaultEffort = "medium", reset = "required")
        var enabled by mutableStateOf(false)
        var confirmed by mutableStateOf("xhigh")
        var requested: String? = null
        compose.setContent {
            love.talos.ui.TalosTheme {
                androidx.compose.foundation.layout.Column {
                    EffortSelector(model, confirmed, true, enabled) { requested = it }
                }
            }
        }
        val extra = compose.onNodeWithText(label(R.string.provider_xhigh))
        val low = compose.onNodeWithText(label(R.string.provider_low))
        extra.assertIsSelected().assertIsNotEnabled()
        low.assertIsNotSelected().assertIsNotEnabled()
        compose.runOnIdle { enabled = true }
        low.performClick()
        extra.assertIsSelected()
        compose.runOnIdle { assertEquals("low", requested); confirmed = checkNotNull(requested) }
        low.assertIsSelected()
        extra.assertIsNotSelected()
    }

    private var selectedMode by mutableStateOf<love.talos.sdk.Mode?>(null)
    private var settings by mutableStateOf<love.talos.sdk.ProviderOptions?>(null)
    private fun showChat(isNew: Boolean = false, files: List<love.talos.sdk.Attachment> = emptyList()) {
        compose.setContent {
            ChatScreen(
                title = "", attachments = files, mode = selectedMode, options = settings,
                computer = "Test laptop",
                provider = "kernel",
                snapshot = snapshot,
                draft = draft,
                isNew = isNew,
                loading = loading,
                sending = sending,
                stopping = stopping,
                offline = offline,
                error = null,
                onBack = {},
                onDraft = { draft = it },
                onSend = { sent.add(draft); sending = true },
                onStop = { stops++; stopping = true },
                onRetry = { retries++; offline = false },
            )
        }
    }

    @Test fun mainStatusOpensMainChatWithoutChangingSideDraft() {
        var status by mutableStateOf<MainChatStatus?>(MainChatStatus.APPROVAL)
        var opened = 0
        draft = "Private draft"
        compose.setContent {
            ChatScreen(
                title = "", computer = "Test", provider = "kernel", snapshot = Snapshot(emptyList(), null, false, false, false),
                draft = draft, isNew = false, loading = false, sending = false, stopping = false,
                offline = false, error = null, onBack = {}, onDraft = { draft = it }, onSend = {},
                onStop = {}, onRetry = {}, side = true, mainStatus = status, onMainStatus = { opened++ },
            )
        }
        compose.onNodeWithText(label(R.string.main_status_approval)).performClick()
        compose.runOnIdle { assertEquals(1, opened); assertEquals("Private draft", draft); status = null }
        compose.onNodeWithText(label(R.string.main_status_approval)).assertDoesNotExist()
    }

    @Test fun privateCommandBeatsBusyRoutingAndThePillOpensOnlySavedSides() {
        val gateway = object : WorkspaceTestGateway() {}
        val row = love.talos.sdk.SideChat("side", "Breakfast", love.talos.sdk.SessionChild.Status.COMPLETED,
            1, "model", "demo", null, "askForApproval")
        val opened = mutableListOf<Pair<String?, String>>()
        var enabled by mutableStateOf(true)
        compose.setContent {
            ChatScreen(
                title = "Main", computer = "Computer", provider = "kernel", gateway = gateway, sessionId = "main",
                snapshot = Snapshot(emptyList(), "turn", false, false, false),
                draft = draft, isNew = false, loading = false, sending = false, stopping = false,
                offline = false, error = null, onBack = {}, onDraft = { draft = it },
                onSend = { sent += draft }, onFollowUp = { sent += draft }, onStop = {}, onRetry = {},
                sides = SideControls(listOf(row), setOf(row.id), enabled) { child, question ->
                    opened += child?.id to question
                    draft = ""
                },
            )
        }
        val field = compose.onNode(hasSetTextAction())
        field.performTextReplacement("/si")
        compose.onNodeWithText("/side").performClick()
        field.performTextReplacement("/SiDe How far?")
        val send = compose.onNodeWithContentDescription(label(R.string.chat_send))
        send.assertIsEnabled().performClick()
        compose.onNodeWithText(label(R.string.side_reply)).performClick()
        compose.onNodeWithText(row.title).performClick()
        compose.runOnIdle {
            assertEquals(listOf(null to "", null to "How far?", "side" to ""), opened)
            assertEquals(emptyList<String>(), sent)
            enabled = false
        }
        field.performTextReplacement("/side private")
        send.assertIsNotEnabled()
    }

    @Test
    fun changingProviderAndTaskRevalidatesAFileOnlyDraft() {
        showChat(isNew = true, files = listOf(love.talos.sdk.Attachment("note", "check.md", "text/markdown", 4)))
        val send = compose.onNodeWithContentDescription(label(R.string.chat_send))
        send.assertIsEnabled()
        for (task in love.talos.sdk.Mode.entries) {
            compose.runOnIdle { selectedMode = task }
            send.assertIsNotEnabled()
        }
        compose.runOnIdle {
            selectedMode = null
            settings = love.talos.sdk.ProviderOptions("codex")
        }
        send.assertIsNotEnabled()
        compose.runOnIdle { settings = settings?.copy(defaultInput = listOf("text")) }
        send.assertIsNotEnabled()
        compose.runOnIdle { settings = settings?.copy(defaultInput = listOf("text", "file")) }
        send.assertIsEnabled()
    }

    @Test
    fun newChatRequiresTextAndDisablesSubmissionWhileSending() {
        showChat(isNew = true)
        compose.onNodeWithText(label(R.string.chat_welcome)).assertIsDisplayed()
        val input = compose.onNode(hasSetTextAction())
        val send = compose.onNodeWithContentDescription(label(R.string.chat_send))
        input.performTextInput("  ")
        send.assertIsNotEnabled()
        input.performTextReplacement("第一行\nSecond line")
        send.assertIsEnabled().performClick()
        compose.onNodeWithContentDescription(label(R.string.chat_sending)).assertIsNotEnabled()
        compose.runOnIdle { assertEquals(listOf("第一行\nSecond line"), sent) }
    }

    @Test
    fun retryKeepsDraftAndDoesNotSendIt() {
        draft = "keep this"
        loading = true
        showChat()
        val send = compose.onNodeWithContentDescription(label(R.string.chat_send))
        send.assertIsNotEnabled()
        compose.onNodeWithText(label(R.string.chat_loading)).assertIsDisplayed()
        compose.runOnIdle {
            loading = false
            offline = true
            snapshot = Snapshot(emptyList(), null, false, false, false)
        }
        send.assertIsNotEnabled()
        compose.onNodeWithText(label(R.string.chat_retry)).performClick()
        compose.onNodeWithText("keep this").assertIsDisplayed()
        send.assertIsEnabled()
        compose.runOnIdle {
            assertEquals(1, retries)
            assertEquals(emptyList<String>(), sent)
        }
    }

    @Test
    fun streamingPreservesHistoryPositionUntilJumpToLatest() {
        val history = List(100) { Message("m$it", "turn", false, "Row $it") }
        snapshot = Snapshot(history, "turn", false, false, false)
        showChat()
        compose.onNodeWithText("Row 99").assertIsDisplayed()
        compose.onNode(hasScrollToIndexAction()).performScrollToIndex(80)
        compose.onNodeWithText("Row 20").assertIsDisplayed()
        compose.runOnIdle {
            snapshot = snapshot!!.copy(messages = history + Message("next", "turn", false, "Latest"))
        }
        compose.onNodeWithText("Row 20").assertIsDisplayed()
        compose.onNodeWithContentDescription(label(R.string.chat_latest)).performClick()
        compose.onNodeWithText("Latest").assertIsDisplayed()
    }

    @Test
    fun waitingRequestReplacesStopAndCompletionUnlocksComposer() {
        draft = "next"
        val active = Snapshot(
            listOf(Message("q", "turn", true, "Question"), Message("a", "turn", false, "Answer")),
            "turn", false, false, false,
        )
        snapshot = active.copy(waitingForInput = true)
        showChat()
        compose.onNodeWithText("Answer").assertIsDisplayed()
        compose.onNodeWithText(label(R.string.chat_waiting)).assertIsDisplayed()
        val stop = compose.onNodeWithText(label(R.string.chat_stop))
        val send = compose.onNodeWithContentDescription(label(R.string.chat_send))
        stop.assertDoesNotExist()
        send.assertIsNotEnabled()
        compose.runOnIdle { snapshot = active }
        stop.performClick()
        compose.onNodeWithText(label(R.string.chat_stopping)).assertIsNotEnabled()
        compose.runOnIdle {
            assertEquals(1, stops)
            snapshot = active.copy(activeTurnId = null)
            stopping = false
        }
        stop.assertDoesNotExist()
        send.assertIsEnabled()
    }
}

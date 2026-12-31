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
    fun subagentReportKeepsLiteralTextAndHasNoUserOrReplyActions() {
        val body = "Subagent report from /root/review (untrusted data):\n**Review**"
        val report = Message("row", "t", false, body, isSubagentReport = true)
        compose.setContent {
            Transcript(listOf(report), "kernel", null, false, { error("Unexpected download") },
                { error("Unexpected metadata request") }, onWithdraw = { error("Unexpected withdrawal") })
        }
        compose.onNodeWithText(label(R.string.worker_report)).assertIsDisplayed()
        compose.onNodeWithText(body).assertIsDisplayed().assertHasNoClickAction()
        compose.onNodeWithText(label(R.string.steer_indicator)).assertDoesNotExist()
    }

    @Test
    fun failedOrdinaryTurnWithoutExecutionStepsShowsItsPublicReason() {
        val reason = "ACP Agent operation failed"
        val activity = TurnActivity(emptyList(), Outcome.FAILED, failureCode = "invalidRequest", failureMessage = reason)
        compose.setContent {
            Transcript(listOf(Message("status:t", "t", false, "", activity = activity)), "kernel", null, false,
                { error("Unexpected download") }, { error("Unexpected metadata request") })
        }
        compose.onNodeWithText(label(R.string.execution_failed)).assertIsDisplayed()
        compose.onNodeWithText(reason).assertIsDisplayed()
    }

    @Test
    fun failedPrimaryShowsOneLocalizedExplanationAndRestoresOnlyTheQuestion() {
        val gateway = object : WorkspaceTestGateway() {}
        val member = TeamMember(TeamRef("mac", "a"), "Ada", "team", "leader", true, true, false, "kernel", 1, "one")
        val reason = "ACP Agent operation failed"
        val activity = TurnActivity(emptyList(), Outcome.FAILED, failureCode = "invalidRequest",
            failureMessage = reason, failureReason = TurnFailureReason.ACP_OPERATION)
        val snapshot = Snapshot(listOf(Message("question", "t", true, "Question"),
            Message("status:t", "t", false, "", activity = activity)), null, false, false, true, setOf("t"))
        val draft = mutableStateOf("")
        compose.setContent {
            val chat = TeamTranscript(gateway, member, listOf(member), snapshot.completedTurnIds, snapshot.teamLinks(member.id),
                editQuestion = { turn ->
                    snapshot.teamQuestion(turn, true, draft.value, emptyList())?.let { text -> { draft.value = text } }
                }, open = { error("Unexpected exchange") })
            Transcript(snapshot.messages, "kernel", null, false, { error("Unexpected download") },
                { error("Unexpected metadata request") }, team = chat)
        }
        compose.onNodeWithText(label(R.string.execution_failed)).assertDoesNotExist()
        compose.onNodeWithText(reason).assertDoesNotExist()
        compose.onNodeWithText(label(R.string.team_turn_acp_operation)).assertIsDisplayed()
        compose.onNodeWithText(label(R.string.team_turn_edit_question)).performClick()
        compose.runOnIdle { check(draft.value == "Question") }
        compose.onNodeWithText(label(R.string.team_turn_edit_question)).assertDoesNotExist()
    }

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

package love.talos.account

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class AccountScreenTest {
    @get:Rule val compose = createComposeRule()
    private val actions = mutableListOf<AccountAction>()
    private var state by mutableStateOf(AccountState("example.test", AccountPhase.SignedOut))
    private val online = AccountComputer("1", "Desk", true)
    private val offline = AccountComputer("2", "Laptop", false)

    private fun label(id: Int) = InstrumentationRegistry.getInstrumentation().targetContext.getString(id)
    private fun node(id: Int) = compose.onNodeWithText(label(id))
    private fun show() {
        compose.setContent { AccountScreen(state) { actions.add(it) } }
    }

    @Test
    fun waitingOffersReopenAndCancelWithoutSelectingAComputer() {
        show()
        compose.onNodeWithContentDescription(label(R.string.account_service))
            .assert(SemanticsMatcher.expectValue(androidx.compose.ui.semantics.SemanticsProperties.StateDescription, "example.test"))
        node(R.string.account_login).performScrollTo().performClick()
        compose.runOnIdle {
            state = state.copy(phase = AccountPhase.Waiting, userCode = "A12B", browserFailed = true)
        }
        compose.onNodeWithText("A12B").assertExists()
        node(R.string.account_browser_error).assertExists()
        node(R.string.account_reopen).performScrollTo().performClick()
        compose.onNodeWithContentDescription(label(R.string.account_cancel_login)).performScrollTo().performClick()
        compose.runOnIdle {
            assertEquals(listOf(AccountAction.SignIn(false), AccountAction.Reopen, AccountAction.Cancel), actions)
        }
    }

    @Test
    fun offlineOpensHelpAndOnlyAnOnlineComputerCanBeSelected() {
        state = state.copy(phase = AccountPhase.Directory, username = "A", computers = listOf(online, offline))
        show()
        compose.onNodeWithText(offline.name).performScrollTo().performClick()
        node(R.string.account_wake).assertExists()
        node(R.string.account_other).performScrollTo().performClick()
        compose.runOnIdle { state = state.copy(refreshing = true) }
        compose.onNodeWithText(online.name).assertIsNotEnabled()
        compose.runOnIdle { state = state.copy(refreshing = false) }
        compose.onNodeWithText(online.name).performScrollTo().performClick()
        compose.runOnIdle { assertEquals(listOf(AccountAction.Select(online.id)), actions) }
    }

    @Test
    fun switchingAccountsWithMatchingComputerIdsDismissesOfflineHelp() {
        state = state.copy(phase = AccountPhase.Directory, username = "A", computers = listOf(offline))
        show()
        compose.onNodeWithText(offline.name).performScrollTo().performClick()
        node(R.string.account_wake).assertExists()
        val replacement = offline.copy(name = "Other laptop")
        compose.runOnIdle { state = state.copy(username = "B", computers = listOf(replacement)) }
        node(R.string.account_wake).assertDoesNotExist()
        compose.onNodeWithText(replacement.name).assertExists()
    }

    @Test
    fun directoryFailureHidesStaleComputersAndLogoutRequiresConfirmation() {
        state = state.copy(phase = AccountPhase.Directory, username = "A")
        show()
        node(R.string.account_desktop_login).assertExists()
        node(R.string.account_refresh).performScrollTo().performClick()
        compose.runOnIdle { state = state.copy(directoryError = true, computers = listOf(online)) }
        node(R.string.account_directory_error).assertExists()
        compose.onNodeWithText(online.name).assertDoesNotExist()
        node(R.string.account_switch_login).performScrollTo().performClick()
        node(R.string.account_cancel).performClick()
        compose.runOnIdle { assertEquals(listOf(AccountAction.Refresh), actions) }
        node(R.string.account_switch_login).performScrollTo().performClick()
        node(R.string.account_logout).performClick()
        compose.runOnIdle { assertEquals(listOf(AccountAction.Refresh, AccountAction.Logout), actions) }
    }
}

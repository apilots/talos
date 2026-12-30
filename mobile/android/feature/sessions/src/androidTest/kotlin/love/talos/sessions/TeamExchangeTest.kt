package love.talos.sessions

import androidx.compose.material3.Text
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test

class TeamExchangeTest {
    @get:Rule val compose = createComposeRule()

    private val source = TeamMember(TeamRef("mac", "a"), "Ada", "team", "leader", true, true, false, "kernel", 1, "one")
    private val peer = source.copy(agentRef = TeamRef("mac", "b"), name = "Ben", conversationSessionId = "two")

    @Test fun peerFirstGroupsStayOnTheRightAndOpenOnlyThatPeer() {
        val contact = TeamContact(source.id, "request", peer.id)
        val lines = listOf(TeamMessage("b", "a", "First"), TeamMessage("a", "c", "Private"),
            TeamMessage("b", "a", "Second"), TeamMessage("a", "b", "Reply"))
        val direct = InstrumentationRegistry.getInstrumentation().targetContext.getString(R.string.team_primary, peer.name)
        var opened: TeamMember? = null
        compose.setContent {
            TeamExchange(source, peer, contact, lines.filter(contact::includes), { opened = it }) {
                Text("face-${it?.id}")
            }
        }
        compose.onNodeWithText("Private").assertDoesNotExist()
        compose.onNodeWithText("Second").assertIsDisplayed()
        compose.onAllNodesWithText("face-b").assertCountEquals(1)
        compose.onAllNodesWithText("Ben").assertCountEquals(1)
        val left = compose.onNodeWithText("Ada").fetchSemanticsNode().boundsInRoot
        val right = compose.onNodeWithText("Ben").fetchSemanticsNode().boundsInRoot
        assertTrue(left.right < right.left)
        compose.onNodeWithText(direct).performClick()
        compose.runOnIdle { assertEquals(peer, opened) }
    }

    @Test fun handoffCentersTheEntireLinkAndKeepsLongNamesOnOneLine() {
        val contact = TeamContact(source.id, "request", peer.id, time = 1700000000.0, handoff = true)
        val longName = "Research and Engineering ".repeat(5).trim()
        val name = mutableStateOf(source.name)
        var opened: TeamContact? = null
        compose.setContent {
            TeamContactLink(contact, listOf(source.copy(name = name.value), peer)) { opened = it }
        }
        val center = compose.onRoot().fetchSemanticsNode().boundsInRoot.center.x
        for (value in listOf(source.name, longName)) {
            compose.runOnIdle { name.value = value }
            val first = compose.onNodeWithText(value, useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
            val last = compose.onNodeWithText("›", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
            assertEquals(center, (first.left + last.right) / 2, 1f)
            assertEquals(first.center.y, last.center.y, 1f)
            assertTrue(first.right < last.left)
        }
        compose.onNodeWithText(peer.name).performClick()
        compose.runOnIdle { assertEquals(contact, opened) }
    }

    @Test fun eachRecipientAndLaterDeliveryHasItsOwnReceipt() {
        val first = TeamReceipt("e", "turn", "first", "activity", listOf("b", "c", "b"), emptyList(), null, null)
        val chat = Snapshot(emptyList(), null, false, false, false, teamReceipts = listOf(first,
            first.copy(id = "new", requestId = "next", agentIds = listOf("b"))))
        val opened = mutableListOf<Pair<String, String>>()
        compose.setContent {
            androidx.compose.foundation.layout.Column {
                chat.teamLinks(source.id).single().contacts.forEach { contact ->
                    TeamContactLink(contact, listOf(source, peer)) { opened.add(it.request to it.peer) }
                }
            }
        }
        compose.onAllNodesWithText("Ben")[0].performClick()
        compose.onNodeWithText("c").performClick()
        compose.onAllNodesWithText("Ben")[1].performClick()
        compose.runOnIdle { assertEquals(listOf("first" to "b", "first" to "c", "next" to "b"), opened) }
    }
}

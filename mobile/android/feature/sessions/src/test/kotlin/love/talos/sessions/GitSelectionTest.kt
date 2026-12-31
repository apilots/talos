package love.talos.sessions

import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import love.talos.sdk.GitBranch
import love.talos.sdk.GitCheckout
import love.talos.sdk.GitPlacement
import org.junit.Assert.*
import org.junit.Test

class GitSelectionTest {
    @Test
    fun remoteTrackingBranchesOnlyApplyToNewWorktrees() {
        val main = GitBranch("main", "refs/heads/main", "local")
        val dev = GitBranch("origin/dev", "refs/remotes/origin/dev", "remoteTracking")
        val checkout = GitCheckout("/repo", main.fullRef, listOf(main, dev))
        val current = GitSelection(checkout, null)
        assertNull(current.select(main))
        assertNull(current.select(dev))
        assertEquals(GitPlacement.Worktree(), current.toggle())
        val selected = GitSelection(checkout, current.toggle()).select(dev)
        assertEquals(GitPlacement.Worktree(dev.fullRef), selected)
        assertNull(GitSelection(checkout, selected).toggle())
    }

    @Test
    fun pluginInsertionReplacesTheSelectionAndKeepsSurroundingWhitespace() {
        val result = insertPlugin(TextFieldValue("检查旧代码", TextRange(2, 3)), "lint")
        assertEquals("检查 \$lint 代码", result.text)
        assertEquals(TextRange(9), result.selection)
        assertEquals("\$lint review", insertPlugin(TextFieldValue(" review"), "lint").text)
    }
}

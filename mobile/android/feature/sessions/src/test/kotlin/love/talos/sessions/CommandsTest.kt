package love.talos.sessions

import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import org.junit.Assert.*
import org.junit.Test

class CommandsTest {
    private fun atEnd(text: String) = TextFieldValue(text, TextRange(text.length))

    @Test fun suggestionsRespectWordBoundariesSelectionsAndImeComposition() {
        assertNull(CommandsTrigger.active(atEnd("/usr/bin")))
        assertNull(CommandsTrigger.active(atEnd("foo\$review")))
        assertNull(CommandsTrigger.active(TextFieldValue("/goal", TextRange(2))))
        assertNull(CommandsTrigger.active(TextFieldValue("/goal", TextRange(0, 5))))
        assertNull(CommandsTrigger.active(atEnd("/goal").copy(composition = TextRange(1, 5))))
        assertEquals("goal", CommandsTrigger.active(atEnd(" /goal"))?.query)
    }

    @Test fun sideRequiresTheLeadingTokenAndPreservesMultilineInput() {
        assertEquals("", sideQuestion("/SIDE"))
        assertEquals("How far?\nNext?", sideQuestion("/Side  How far?\nNext? "))
        for (text in listOf("/si", "/sideways", "/side.a", "text /side", " /side", "/other")) {
            assertNull(sideQuestion(text))
        }
    }

    @Test fun replacementPreservesTheSuffixAndUsesUtf16Offsets() {
        val text = "🧪，\$re!"
        val trigger = checkNotNull(CommandsTrigger.active(TextFieldValue(text, TextRange(text.lastIndex))))
        val edit = trigger.replace(text, "review")
        assertEquals("🧪，\$review!", edit.text)
        assertEquals(edit.text.lastIndex, edit.selection.start)
        val slash = checkNotNull(CommandsTrigger.active(atEnd("note /st")))
        assertEquals("note ", slash.replace("note /st", null).text)
    }
}

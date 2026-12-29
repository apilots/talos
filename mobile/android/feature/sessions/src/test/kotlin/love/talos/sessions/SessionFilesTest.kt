package love.talos.sessions

import love.talos.sdk.Attachment
import love.talos.sdk.SessionFileCategory.PUBLISHED
import love.talos.sdk.SessionFileCategory.UPLOADS
import love.talos.sdk.SessionFileItem
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.ZoneOffset

class SessionFilesTest {
    @Test
    fun markdownMatchesFileExtensionsAndParameterizedMediaTypes() {
        assertTrue(Attachment("one", "report", "Text/X-Markdown; charset=UTF-8").isMarkdown)
        assertTrue(Attachment("two", "report.MD", "application/octet-stream").isMarkdown)
        assertFalse(Attachment("three", "report.md.txt", "text/plain").isMarkdown)
    }

    @Test
    fun adjacentPhotosRespectSourceDayDocumentAndFiveMinuteBoundaries() {
        fun photo(id: String, time: Long) = SessionFileItem(UPLOADS, Attachment(id, id, "image/png"), time)
        val items = listOf(
            photo("yesterday", 86399),
            photo("midnight", 86400),
            photo("next", 86401),
            photo("published", 86402).copy(category = PUBLISHED),
            photo("before", 86403),
            SessionFileItem(UPLOADS, Attachment("note", "note.md", "text/markdown"), 86404),
            photo("after", 86405),
            photo("later", 86705),
            photo("later", 86705),
        )
        val groups = groupSessionFiles(items, ZoneOffset.UTC)
        assertEquals(listOf("later", "after", "note", "before", "published", "next", "yesterday"),
            groups.map { it.first.file.id })
        assertEquals(listOf("next", "midnight"), groups[5].files.map { it.id })
        assertFalse(groups[2].showsTime)
    }
}

package love.talos.sessions

import love.talos.sdk.MemoryKind
import org.junit.Assert.assertEquals
import org.junit.Test
import java.time.LocalDate
import java.time.ZoneId

class WorkspaceCatalogTest {
    @Test
    fun dayViewStripsStorageFieldsButPreservesNotesAndUnknownLists() {
        val day = """
            ---
            date: 2026-07-16
            ---
            # Dream Memory 2026-07-16
            ## Memories
            <!-- talos:dream-memory:example -->
            ### Review
            - **Occurred At:** 1234
            - **Kind:** task
            - **Importance:** normal
            - **Durability:** durable
            - **Archived:** false
            Keep this note.
            - **Next:** Check CI
        """.trimIndent()
        assertEquals(listOf("### Review", "Keep this note.", "- **Next:** Check CI"), dayMemoryLines(day))
        assertEquals(listOf("---", "Keep"), dayMemoryLines("---\nKeep"))
    }

    @Test
    fun memoryDayFilterUsesInclusiveLocalMidnightAcrossDaylightSaving() {
        val zone = ZoneId.of("America/Los_Angeles")
        for ((date, hours) in listOf("2026-03-08" to 23L, "2026-11-01" to 25L)) {
            val filter = memoryFilter(" focus ", MemoryKind.TASK, LocalDate.parse(date), zone)
            assertEquals("focus", filter.query)
            assertEquals(MemoryKind.TASK, filter.kind)
            assertEquals(hours * 3600, checkNotNull(filter.untilAt) - checkNotNull(filter.sinceAt) + 1)
        }
    }
}

package love.talos.sessions

import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import org.junit.Assert.assertEquals
import org.junit.Test

class QueuePositionTest {
    @Test
    fun panelCentersOverComposerAndTracksPillWhenKeyboardOpens() {
        val position = QueuePosition(6)
        val window = IntSize(400, 900)
        val size = IntSize(368, 120)
        assertEquals(IntOffset(16, 574), position.calculatePosition(IntRect(24, 700, 132, 744), window,
            LayoutDirection.Ltr, size))
        assertEquals(IntOffset(16, 274), position.calculatePosition(IntRect(180, 400, 288, 444), window,
            LayoutDirection.Ltr, size))
        assertEquals(IntOffset(16, 0), position.calculatePosition(IntRect(200, 80, 308, 124), window,
            LayoutDirection.Rtl, size))
    }
}

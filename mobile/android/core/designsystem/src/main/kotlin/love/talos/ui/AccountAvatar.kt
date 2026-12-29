package love.talos.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import android.icu.text.BreakIterator

@Composable
fun AccountAvatar(name: String, large: Boolean = false) {
    val initials = remember(name) {
        val words = name.trim().split(Regex("\\s+"), limit = 3)
        val characters = BreakIterator.getCharacterInstance()
        words.take(2).joinToString("") { word ->
            characters.setText(word)
            val end = characters.next(if (words.size == 1) 2 else 1)
            if (end == BreakIterator.DONE) word else word.substring(0, end)
        }.uppercase()
    }
    val gradient = Brush.linearGradient(listOf(Color(0xFFCBF7E6), Color(0xFF79C1C3)))
    Box(
        Modifier.size(if (large) 78.dp else 34.dp).background(gradient, CircleShape).clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        Text(initials, fontSize = if (large) 31.sp else 13.6.sp, fontWeight = FontWeight.SemiBold, color = Color(0xFF163C39), maxLines = 1)
    }
}

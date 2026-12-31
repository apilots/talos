package love.talos.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** Equal action slots keep titles centered even when the trailing action is absent. */
@Composable
fun TalosHeader(
    title: String,
    backLabel: String,
    back: () -> Unit,
    subtitle: String? = null,
    enabled: Boolean = true,
    portrait: (@Composable () -> Unit)? = null,
    trailing: @Composable () -> Unit = {},
) {
    Row(Modifier.fillMaxWidth().heightIn(min = 60.dp).padding(horizontal = 14.dp),
        verticalAlignment = Alignment.CenterVertically) {
        IconButton(back, enabled = enabled) {
            Icon(Icons.AutoMirrored.Filled.KeyboardArrowLeft, backLabel,
                Modifier.size(44.dp).background(TalosColors.light, CircleShape).padding(9.dp))
        }
        Column(Modifier.weight(1f).padding(horizontal = 8.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(7.dp)) {
                portrait?.invoke()
                Text(title, Modifier.weight(1f, fill = false).semantics { heading() },
                    fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (!subtitle.isNullOrBlank()) Text(subtitle, color = TalosColors.muted, fontSize = 12.sp,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) { trailing() }
    }
}

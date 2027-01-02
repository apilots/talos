package love.talos.sessions

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ChatBubble
import androidx.compose.material.icons.filled.Shield
import androidx.compose.material.icons.filled.Error
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import love.talos.sdk.SideChat
import love.talos.sdk.SessionChild.Status
import love.talos.ui.TalosColors
import love.talos.ui.stringResource

class SideControls(
    val rows: List<SideChat>, val unread: Set<String>, val enabled: Boolean,
    val open: (SideChat?, String) -> Unit,
)

fun sideQuestion(text: String): String? {
    if (!text.startsWith("/side", ignoreCase = true) || text.getOrNull(5)?.isWhitespace() == false) return null
    return text.drop(5).trim()
}

private enum class Indicator(val label: Int) {
    WAITING(R.string.worker_waiting), REPLY(R.string.side_reply), RUNNING(R.string.chat_running), IDLE(R.string.side_title)
}

private fun SideControls.indicator(row: SideChat) = when {
    row.status == Status.WAITING -> Indicator.WAITING
    row.id in unread -> Indicator.REPLY
    row.status.active -> Indicator.RUNNING
    else -> Indicator.IDLE
}

@Composable
private fun Marker(status: Indicator) {
    val label = stringResource(status.label)
    Box(Modifier.size(15.dp).semantics { stateDescription = label }, contentAlignment = Alignment.Center) {
        if (status == Indicator.RUNNING) {
            CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 1.5.dp, color = LocalContentColor.current)
        } else Spacer(Modifier.size(8.dp).background(when (status) {
            Indicator.WAITING -> TalosColors.gold
            Indicator.REPLY -> TalosColors.blue
            else -> TalosColors.muted.copy(alpha = 0.55f)
        }, CircleShape))
    }
}

@Composable
internal fun SidePill(sides: SideControls) {
    val density = LocalDensity.current
    var selected by remember(sides.enabled) { mutableStateOf(false) }
    val indicator = sides.rows.minOf { sides.indicator(it) }
    val label = if (indicator == Indicator.RUNNING) R.string.side_title else indicator.label
    var top by remember { mutableIntStateOf(0) }
    Box(Modifier.onGloballyPositioned { top = it.positionInWindow().y.toInt() }) {
        Surface(onClick = { selected = !selected }, enabled = sides.enabled, shape = CircleShape,
            color = if (selected) TalosColors.ink else TalosColors.light,
            contentColor = if (selected) TalosColors.base else TalosColors.ink) {
            Row(Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Marker(indicator)
                Text(stringResource(label), fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1)
            }
        }
        if (selected && top > 0) {
            val gap = with(density) { 8.dp.roundToPx() }
            val height = with(density) { (top - WindowInsets.statusBars.getTop(density)).toDp() - 16.dp }
            Popup(remember(gap) { QueuePosition(gap) }, onDismissRequest = { selected = false },
                properties = PopupProperties(focusable = true)) {
                Surface(Modifier.padding(horizontal = 12.dp).widthIn(max = 440.dp).fillMaxWidth()
                    .heightIn(max = height.coerceIn(52.dp, 360.dp)),
                    shape = RoundedCornerShape(18.dp), color = TalosColors.panel, contentColor = TalosColors.ink,
                    border = BorderStroke(1.dp, TalosColors.line), shadowElevation = 4.dp) {
                    LazyColumn(contentPadding = PaddingValues(vertical = 5.dp)) {
                        items(sides.rows, key = { it.id }) { row ->
                            Row(Modifier.fillMaxWidth().clickable {
                                selected = false
                                sides.open(row, "")
                            }.heightIn(min = 48.dp).padding(horizontal = 12.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(9.dp)) {
                                Marker(sides.indicator(row))
                                Text(row.title, fontSize = 14.sp, fontWeight = FontWeight.Medium,
                                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SideSheet(dismiss: () -> Unit, content: @Composable () -> Unit) {
    val sheet = rememberModalBottomSheetState()
    ModalBottomSheet(onDismissRequest = dismiss, sheetState = sheet, containerColor = TalosColors.base) {
        val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
        LaunchedEffect(keyboard, sheet.currentValue) {
            // Wait for the IME resize to update Material's partial/expanded anchors.
            if (keyboard > 0 && sheet.currentValue == SheetValue.PartiallyExpanded) {
                withFrameNanos { }
                sheet.expand()
            }
        }
        // Keep the composer above the bottom edge while Material translates the sheet.
        var offset by remember { mutableIntStateOf(0) }
        Box(Modifier.fillMaxSize().onGloballyPositioned {
            offset = (it.positionInWindow().y.toInt() - (it.parentLayoutCoordinates?.size?.height?.minus(it.size.height) ?: 0))
                .coerceAtLeast(0)
        }.padding(bottom = with(LocalDensity.current) { offset.toDp() })) {
            content()
        }
    }
}

@Composable
internal fun SideHeader(append: (() -> Unit)?, close: () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(stringResource(R.string.side_title), Modifier.weight(1f),
            color = TalosColors.ink, fontSize = 17.sp, fontWeight = FontWeight.SemiBold,
            maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (append != null) TextButton(onClick = append) { Text(stringResource(R.string.side_append)) }
        IconButton(close) { Icon(Icons.Default.Close, stringResource(R.string.worker_close), tint = TalosColors.dim) }
    }
}

/** A compact link to a status in the parent conversation. */
enum class MainChatStatus(internal val label: Int) {
    WAITING(R.string.main_status_waiting),
    APPROVAL(R.string.main_status_approval),
    COMPLETED(R.string.main_status_completed),
    FAILED(R.string.main_status_failed),
    STOPPED(R.string.main_status_stopped),
}

@Composable
internal fun MainStatusPill(status: MainChatStatus, onOpen: () -> Unit) {
    Surface(onClick = onOpen, shape = CircleShape, color = TalosColors.light, contentColor = TalosColors.ink) {
        Row(Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            val icon = when (status) {
                MainChatStatus.WAITING -> Icons.Default.ChatBubble
                MainChatStatus.APPROVAL -> Icons.Default.Shield
                MainChatStatus.COMPLETED -> Icons.Default.Check
                MainChatStatus.FAILED -> Icons.Default.Error
                MainChatStatus.STOPPED -> Icons.Default.Stop
            }
            val tint = when (status) {
                MainChatStatus.WAITING, MainChatStatus.APPROVAL -> TalosColors.gold
                MainChatStatus.COMPLETED -> TalosColors.green
                MainChatStatus.FAILED -> MaterialTheme.colorScheme.error
                MainChatStatus.STOPPED -> TalosColors.muted
            }
            Icon(icon, null, Modifier.size(16.dp), tint = tint)
            Text(stringResource(status.label), fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1)
        }
    }
}

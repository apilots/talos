package love.talos.sessions

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Undo
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import love.talos.ui.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.Message
import love.talos.sdk.QueueAction
import love.talos.sdk.QueuedInput
import love.talos.ui.TalosColors

internal class QueuePosition(private val gap: Int) : PopupPositionProvider {
    override fun calculatePosition(
        anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize,
    ) = IntOffset(
        x = ((windowSize.width - popupContentSize.width) / 2).coerceAtLeast(0),
        y = (anchorBounds.top - gap - popupContentSize.height).coerceAtLeast(0),
    )
}

@Composable
internal fun QueuePanel(
    items: List<QueuedInput>,
    enabled: Boolean,
    busy: Boolean,
    canStart: Boolean,
    steerTurnId: String?,
    error: String?,
    onDismiss: () -> Unit,
    maxHeight: Dp = 420.dp,
    onAction: (QueuedInput, QueueAction) -> Unit,
) {
    var editing by remember { mutableStateOf<QueuedInput?>(null) }
    var text by remember { mutableStateOf("") }
    var saving by remember { mutableStateOf(false) }
    val original = editing
    val writable = enabled && !busy
    var target by remember(items, writable, canStart, steerTurnId) { mutableStateOf<QueuedInput?>(null) }
    LaunchedEffect(items, busy, error, saving) {
        if (saving && !busy) {
            if (error != null) saving = false
            else if (items.any { it.id == editing?.id && it.text == text.trim() }) {
                saving = false
                editing = null
            }
        }
    }
    val gap = with(LocalDensity.current) { 6.dp.roundToPx() }
    val width = (LocalConfiguration.current.screenWidthDp.dp - 32.dp).coerceIn(1.dp, 440.dp)
    Popup(
        popupPositionProvider = remember(gap) { QueuePosition(gap) },
        onDismissRequest = { if (!busy) onDismiss() },
        properties = PopupProperties(focusable = true),
    ) {
        Surface(
            Modifier.width(width).heightIn(max = maxHeight.coerceIn(140.dp, 420.dp)),
            shape = RoundedCornerShape(24.dp), color = TalosColors.panel, contentColor = TalosColors.ink,
            border = BorderStroke(1.dp, TalosColors.line), shadowElevation = 12.dp,
        ) {
            Column(Modifier.padding(horizontal = 16.dp).padding(top = 12.dp, bottom = 8.dp)) {
                Text(stringResource(R.string.queue_panel_title), fontSize = 16.sp,
                    fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(bottom = 4.dp))
                if (original != null) {
                    Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())) {
                        OutlinedTextField(text, { text = it }, Modifier.fillMaxWidth(), enabled = writable,
                            maxLines = 6, label = { Text(stringResource(R.string.queue_panel_edit)) })
                        if (original !in items) {
                            Text(stringResource(R.string.queue_panel_changed), color = TalosColors.gold, fontSize = 13.sp)
                        }
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                            TextButton(enabled = !busy, onClick = { editing = null; saving = false }) {
                                Text(stringResource(R.string.queue_panel_cancel))
                            }
                            TextButton(enabled = writable && original in items && text.trim() != original.text, onClick = {
                                saving = true
                                onAction(original, QueueAction.Edit(text.trim()))
                            }) { Text(stringResource(R.string.queue_panel_save), color = TalosColors.blue) }
                        }
                    }
                } else {
                    LazyColumn(Modifier.weight(1f, fill = false)) {
                        itemsIndexed(items, key = { _, item -> item.id }) { index, item ->
                            if (index > 0) HorizontalDivider(color = TalosColors.line)
                            val expanded = target == item
                            QueueRow(item, index, writable, expanded) {
                                target = if (expanded) null else item
                            }
                            if (expanded) {
                                QueueActions(item, index, items, canStart, steerTurnId, {
                                    target = null
                                    editing = item
                                    text = item.text
                                }) {
                                    target = null
                                    onAction(item, it)
                                }
                            }
                        }
                    }
                }
                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                if (error != null) Text(error, color = TalosColors.gold, fontSize = 13.sp)
            }
        }
    }
}

@Composable
private fun QueueRow(item: QueuedInput, index: Int, enabled: Boolean, expanded: Boolean, toggle: () -> Unit) {
    val label = stringResource(if (expanded) R.string.queue_panel_hide else R.string.queue_panel_show)
    Row(Modifier.fillMaxWidth().clickable(enabled, label, Role.Button, toggle)
        .heightIn(min = 44.dp).padding(vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("${index + 1}.", color = TalosColors.muted, fontSize = 15.sp)
        Text(if (item.text.isBlank()) stringResource(R.string.queue_panel_file) else item.text,
            Modifier.weight(1f), fontSize = 15.sp, lineHeight = 21.sp)
        Icon(if (expanded) Icons.Default.ExpandLess else Icons.Default.MoreHoriz, null,
            Modifier.width(32.dp), tint = TalosColors.dim)
    }
}

@Composable
private fun QueueActions(
    item: QueuedInput, index: Int, items: List<QueuedInput>, canStart: Boolean,
    steerTurnId: String?, edit: () -> Unit, change: (QueueAction) -> Unit,
) {
    val reveal = remember { BringIntoViewRequester() }
    LaunchedEffect(reveal) {
        withFrameNanos { }
        reveal.bringIntoView()
    }
    Row(Modifier.fillMaxWidth().bringIntoViewRequester(reveal).horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.End, verticalAlignment = Alignment.CenterVertically) {
        if (steerTurnId != null && item.canSteer) {
            QueueCommand(R.string.queue_panel_steer, R.string.queue_action_steer, Icons.Default.NorthEast) {
                change(QueueAction.Steer(steerTurnId))
            }
        } else if (canStart) {
            QueueCommand(R.string.queue_panel_start, R.string.queue_action_start, Icons.Default.PlayArrow) {
                change(QueueAction.Start)
            }
        }
        QueueCommand(R.string.queue_panel_edit, R.string.queue_action_edit, Icons.Default.Edit, act = edit)
        if (index > 0) QueueCommand(R.string.queue_panel_up, R.string.queue_action_up,
            Icons.Default.ArrowUpward) { change(QueueAction.Swap(items[index - 1])) }
        if (index < items.lastIndex) QueueCommand(R.string.queue_panel_down, R.string.queue_action_down,
            Icons.Default.ArrowDownward) { change(QueueAction.Swap(items[index + 1])) }
        VerticalDivider(Modifier.height(16.dp), color = TalosColors.line)
        QueueCommand(R.string.queue_panel_recall, R.string.queue_action_recall, Icons.AutoMirrored.Filled.Undo,
            destructive = true) { change(QueueAction.Recall) }
    }
}

@Composable
private fun QueueCommand(label: Int, shortLabel: Int, icon: ImageVector, destructive: Boolean = false, act: () -> Unit) {
    val description = stringResource(label)
    val color = if (destructive) MaterialTheme.colorScheme.error else TalosColors.ink
    Box(Modifier.size(48.dp, 40.dp).clickable(role = Role.Button, onClick = act).semantics { contentDescription = description },
        contentAlignment = Alignment.Center) {
        if (LocalDensity.current.fontScale > 1.1f) Icon(icon, null, Modifier.size(19.dp), tint = color)
        else Text(stringResource(shortLabel), color = color, fontSize = 13.sp, maxLines = 1)
    }
}

@Composable
internal fun SteeringIndicator(message: Message, busy: Boolean, withdraw: ((Message) -> Unit)?) {
    val target = message.steering ?: return
    val label = when {
        target.ended -> R.string.steer_ended
        busy -> R.string.steer_withdrawing
        else -> R.string.steer_indicator
    }
    var open by remember(message.id, target, busy, withdraw != null) { mutableStateOf(false) }
    Row(Modifier.status(), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Text("↳", color = TalosColors.muted)
        Text(stringResource(label), color = TalosColors.muted, fontSize = 13.sp)
        if (!target.ended && withdraw != null) {
            Box {
                val description = message.text.take(48).ifBlank { target.messageId }
                IconButton(onClick = { open = true }, enabled = !busy) {
                    Icon(Icons.Default.MoreHoriz, stringResource(R.string.steer_actions, description),
                        Modifier.size(20.dp), tint = TalosColors.muted)
                }
                DropdownMenu(open, onDismissRequest = { open = false }) {
                    DropdownMenuItem({ Text(stringResource(R.string.steer_cancel)) }, {
                        open = false
                        withdraw(message)
                    }, enabled = !busy)
                }
            }
        }
    }
}

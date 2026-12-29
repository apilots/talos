package love.talos.sessions

import android.text.format.DateUtils
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Flag
import androidx.compose.material.icons.filled.Loop
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import love.talos.sdk.Mode
import love.talos.sdk.ModeAction
import love.talos.sdk.ModeSnapshot
import love.talos.sdk.ModeTask
import love.talos.ui.TalosColors
import java.util.concurrent.TimeUnit

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ModesPanel(
    snapshot: ModeSnapshot,
    busy: Boolean,
    onAction: (ModeTask, ModeAction) -> Unit,
    onDismiss: () -> Unit,
    computer: String = "",
    readOnly: Boolean = false,
    endedStatus: String? = null,
    onSource: (() -> Unit)? = null,
) {
    val tasks = snapshot.tasks
    // A completed task closes the tray on the next effect. Do not render an empty sheet in between.
    if (tasks.isEmpty()) return
    var selected by remember(snapshot.sessionId) { mutableStateOf<ModeTask?>(null) }
    val task = tasks.singleOrNull() ?: tasks.find { it.mode == selected?.mode && it.id == selected?.id }
    val enabled = !busy && !snapshot.pendingSettlement
    var confirming by remember(task, enabled) { mutableStateOf(false) }
    val goal = task?.mode == Mode.GOAL
    val heading = when {
        task == null -> R.string.loop_tasks
        confirming -> if (goal) R.string.goal_confirm else R.string.loop_confirm
        endedStatus == "cleared" -> R.string.workspace_cleared
        endedStatus == "complete" -> R.string.workspace_done
        endedStatus == "stopped" -> R.string.workspace_stopped
        !goal -> R.string.loop_scheduled
        task.paused -> R.string.goal_paused
        else -> R.string.goal_active
    }
    ModalBottomSheet(onDismissRequest = onDismiss, containerColor = TalosColors.panel) {
        Row(Modifier.padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            if (confirming || (task != null && tasks.size > 1)) {
                IconButton(onClick = { if (confirming) confirming = false else selected = null }) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.chat_back))
                }
            }
            Icon(if (goal) Icons.Default.Flag else Icons.Default.Loop, null,
                Modifier.padding(horizontal = 8.dp), tint = if (goal) TalosColors.gold else TalosColors.blue)
            Column(Modifier.weight(1f)) {
                Text(stringResource(heading), style = MaterialTheme.typography.titleMedium)
                if (computer.isNotBlank()) Text(computer, color = TalosColors.muted, style = MaterialTheme.typography.bodySmall)
            }
            IconButton(onDismiss) { Icon(Icons.Default.Close, stringResource(R.string.attach_close)) }
        }
        if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        key(task?.id, confirming) {
            LazyColumn(
                contentPadding = PaddingValues(20.dp, 12.dp, 20.dp, 28.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (snapshot.pendingSettlement) item { Text(stringResource(R.string.modes_wait)) }
                if (task == null) {
                    items(tasks, key = { it.id }) { item ->
                        Row(Modifier.fillMaxWidth().clickable { selected = item }.heightIn(min = 60.dp),
                            verticalAlignment = Alignment.CenterVertically) {
                            Text(item.text, Modifier.weight(1f), maxLines = 3, overflow = TextOverflow.Ellipsis)
                            Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null)
                        }
                    }
                } else {
                    if (confirming) item { Text(stringResource(if (goal) R.string.goal_warning else R.string.loop_warning)) }
                    item { SelectionContainer { Text(task.text, color = TalosColors.dim) } }
                    if (!confirming && !goal) item { LoopSchedule(task) }
                    if (!confirming && onSource != null) item {
                        OutlinedButton(onSource, Modifier.fillMaxWidth(), enabled = !busy) {
                            Text(stringResource(R.string.workspace_source))
                        }
                    }
                    if (readOnly) return@LazyColumn
                    val toggle = task.toggle
                    if (!confirming && toggle != null) item {
                        Button({ onAction(task, toggle) }, Modifier.fillMaxWidth(), enabled = enabled) {
                            Text(stringResource(if (task.paused) R.string.goal_resume else R.string.goal_pause))
                        }
                    }
                    item {
                        val label = stringResource(if (goal) R.string.goal_clear else R.string.loop_stop)
                        if (confirming) {
                            Button({
                                confirming = false
                                onAction(task, task.cancellation)
                            }, Modifier.fillMaxWidth(), enabled = enabled) { Text(label) }
                        } else {
                            OutlinedButton({ confirming = true }, Modifier.fillMaxWidth(), enabled = enabled) { Text(label) }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LoopSchedule(task: ModeTask) {
    val minutes = task.intervalMinutes
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(when (minutes) {
            null -> stringResource(R.string.loop_model)
            1L -> stringResource(R.string.loop_minute)
            else -> stringResource(R.string.loop_interval, minutes)
        })
        task.nextDueAt?.let { seconds ->
            val due = DateUtils.formatDateTime(LocalContext.current, TimeUnit.SECONDS.toMillis(seconds),
                DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME)
            Text(stringResource(R.string.loop_next, due), color = TalosColors.muted)
        }
    }
}

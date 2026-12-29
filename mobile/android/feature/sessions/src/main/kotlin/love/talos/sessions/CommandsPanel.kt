package love.talos.sessions

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bolt
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Extension
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import love.talos.sdk.*
import love.talos.ui.TalosColors

@Composable
internal fun CommandsPanel(state: CommandsState) {
    val context = state.context ?: return
    val feedback = state.feedback
    if (feedback.confirming) AlertDialog(
        onDismissRequest = { feedback.confirming = false },
        title = { Text(stringResource(R.string.commands_confirm)) },
        text = { Text(stringResource(R.string.commands_warning)) },
        confirmButton = {
            TextButton(onClick = { state.change(ContextAction.CLEAR) }, enabled = context.canManage) {
                Text(stringResource(R.string.commands_clear), color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = {
            TextButton(onClick = { feedback.confirming = false }) { Text(stringResource(R.string.commands_cancel)) }
        },
    )
    val result = feedback.response
    if (result != 0) {
        LaunchedEffect(result, context.snapshot?.activeTurnId) {
            when (result) {
                R.string.commands_status -> {
                    val id = context.sessionId ?: return@LaunchedEffect
                    try {
                        feedback.status = context.gateway.sessionActions(id, context.projectId)
                    } catch (_: TalosException) {
                        feedback.status = null
                    }
                }
                R.string.commands_clear_done, R.string.commands_compact_done -> {
                    delay(4000)
                    feedback.response = 0
                }
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.heightIn(min = 44.dp)) {
            if (feedback.busy) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
            Text(stringResource(result), Modifier.weight(1f).padding(start = 6.dp), fontWeight = FontWeight.SemiBold)
            if (result == R.string.commands_status) {
                Text(stringResource(if (context.snapshot?.activeTurnId == null) R.string.commands_ready
                    else R.string.chat_running), color = TalosColors.green, fontSize = 13.sp)
            }
            if (!feedback.busy) IconButton(onClick = { feedback.response = 0 }) {
                Icon(Icons.Default.Close, stringResource(R.string.worker_close))
            }
        }
        if (result == R.string.commands_status) {
            val status = feedback.status
            Text(providerName(context.provider) + (status?.modelId?.let { " · $it" } ?: ""), fontSize = 14.sp)
            Detail(R.string.commands_project, context.projectId ?: stringResource(R.string.commands_personal))
            Detail(R.string.commands_session, context.sessionId.orEmpty())
            val used = status?.contextUsedTokens
            val limit = status?.contextWindowTokens
            if (used != null && limit != null && limit > 0) {
                Detail(R.string.commands_context, "$used / $limit tokens")
                LinearProgressIndicator(progress = { (used.toFloat() / limit).coerceIn(0f, 1f) },
                    modifier = Modifier.fillMaxWidth(), color = TalosColors.blue)
            }
            status?.sessionTotalTokens?.let { Detail(R.string.commands_total, "$it tokens") }
        }
        HorizontalDivider(Modifier.padding(vertical = 8.dp), color = TalosColors.line)
    }
    val trigger = state.trigger
    if (trigger != null) key(trigger, context.gateway) {
        var skills by remember { mutableStateOf<List<ComposerSkill>?>(null) }
        var failed by remember { mutableStateOf(false) }
        LaunchedEffect(Unit) {
            delay(120)
            try {
                val rows = context.gateway.suggestSkills(trigger.query)
                ensureActive()
                skills = rows
            } catch (_: TalosException) {
                failed = true
            }
        }
        val visible = skills.orEmpty().filterNot { skill ->
            skill.scope == "system" && state.commands.any {
                (it == ComposerCommand.GOAL || it == ComposerCommand.LOOP) && it.name.equals(skill.name, true)
            }
        }
        Row {
            LazyColumn(Modifier.weight(1f).heightIn(min = 44.dp, max = 180.dp)) {
                items(state.commands) { command ->
                    Row(Modifier.fillMaxWidth().clickable { state.choose(command) }.heightIn(min = 44.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Text("/" + command.name.lowercase(), Modifier.weight(1f), fontWeight = FontWeight.Medium)
                        Text(stringResource(command.label), color = TalosColors.muted, fontSize = 13.sp)
                    }
                }
                items(visible) { skill -> SkillRow(skill) { state.choose(skill) } }
                item {
                    when {
                        failed -> Text(stringResource(R.string.commands_error), color = TalosColors.gold)
                        skills == null -> LinearProgressIndicator(Modifier.fillMaxWidth())
                        state.commands.isEmpty() && visible.isEmpty() ->
                            Text(stringResource(R.string.commands_empty), color = TalosColors.muted)
                    }
                }
            }
            IconButton(onClick = state.dismiss) {
                Icon(Icons.Default.Close, stringResource(R.string.commands_close))
            }
        }
        HorizontalDivider(Modifier.padding(vertical = 6.dp), color = TalosColors.line)
    }
    if (feedback.plugins) WorkspacePluginPicker(context.gateway, state::insertPlugin) { feedback.plugins = false }
}

@Composable
private fun Detail(label: Int, value: String) {
    Row(Modifier.fillMaxWidth().padding(vertical = 3.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(stringResource(label), color = TalosColors.muted, fontSize = 13.sp)
        Spacer(Modifier.weight(1f))
        Text(value, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun SkillRow(skill: ComposerSkill, pick: () -> Unit) {
    Row(Modifier.fillMaxWidth().clickable(onClick = pick).heightIn(min = 48.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Icon(if (skill.scope == "plugin") Icons.Default.Extension else Icons.Default.Bolt, null,
            Modifier.size(18.dp), tint = TalosColors.blue)
        Column(Modifier.weight(1f)) {
            Text(skill.title, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(skill.summary, fontSize = 12.sp, color = TalosColors.muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Text(skill.scope, fontSize = 12.sp, color = TalosColors.muted)
    }
}

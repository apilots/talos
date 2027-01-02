package love.talos.sessions

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.CallSplit
import androidx.compose.material.icons.automirrored.outlined.ManageSearch
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import love.talos.ui.pluralStringResource
import love.talos.ui.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import love.talos.sdk.*
import love.talos.sdk.ToolStep.State
import love.talos.ui.TalosColors
import java.text.DateFormat
import java.text.DecimalFormat
import java.util.Date
import java.util.Locale

internal fun durationLabel(ms: Long?): String? {
    if (ms == null || ms <= 0) return null
    if (ms < 1000) return "${ms}ms"
    if (ms < 10000) {
        val tenths = (ms + 50) / 100
        return if (tenths % 10 == 0L) "${tenths / 10}s" else "${tenths / 10}.${tenths % 10}s"
    }
    val seconds = ms / 1000 + if (ms % 1000 >= 500) 1 else 0
    return if (seconds < 60) "${seconds}s" else "${seconds / 60}m${(seconds % 60).toString().padStart(2, '0')}s"
}

@Composable
private fun activityLabel(activity: TurnActivity): String {
    val label = stringResource(when (activity.outcome) {
        Outcome.RUNNING -> R.string.execution_running
        Outcome.PAUSED -> R.string.execution_elapsed
        Outcome.COMPLETED -> R.string.execution_done
        Outcome.INTERRUPTED -> R.string.execution_interrupted
        Outcome.FAILED -> when (activity.failureCode) {
            "unsupportedAttachment" -> R.string.attach_model_unsupported
            else -> R.string.execution_failed
        }
        Outcome.STOPPED -> R.string.execution_stopped
    })
    val start = activity.startedAtMs
    val duration = if (activity.outcome == Outcome.RUNNING && start != null) {
        val elapsed by produceState(System.currentTimeMillis() - start, start) {
            while (true) {
                delay(1000)
                value = System.currentTimeMillis() - start
            }
        }
        elapsed
    } else activity.durationMs
    return listOfNotNull(label, durationLabel(duration)).joinToString(" · ")
}

@Composable
private fun Disclosure(
    title: String,
    expanded: Boolean,
    enabled: Boolean = true,
    active: Boolean = false,
    failed: Boolean = false,
    icon: ImageVector? = null,
    toggle: () -> Unit,
) {
    val state = stringResource(if (expanded) R.string.execution_expanded else R.string.execution_collapsed)
    val action = if (enabled) Modifier.clickable(role = Role.Button, onClick = toggle)
        .semantics { stateDescription = state } else Modifier
    Row(Modifier.fillMaxWidth().then(action).heightIn(min = 44.dp), verticalAlignment = Alignment.CenterVertically) {
        val color = when {
            failed -> MaterialTheme.colorScheme.error
            active -> TalosColors.blue
            else -> TalosColors.muted
        }
        if (icon != null) {
            Icon(icon, null, Modifier.size(16.dp), tint = color)
            Spacer(Modifier.width(7.dp))
        }
        Text(title, Modifier.weight(1f, fill = false), color = color,
            fontSize = 14.sp, lineHeight = 20.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
        if (enabled) Icon(if (expanded) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown,
            null, Modifier.size(18.dp), tint = color)
    }
}

@Composable
internal fun ExecutionView(
    activity: TurnActivity, teamFailure: Boolean = false, files: @Composable (List<Attachment>) -> Unit,
) {
    val live = activity.outcome == Outcome.RUNNING || activity.outcome == Outcome.PAUSED
    var expanded by rememberSaveable(live) { mutableStateOf(live) }
    val label = if (teamFailure) stringResource(R.string.execution_summary) else activityLabel(activity)
    Disclosure(label, expanded, enabled = activity.items.isNotEmpty(),
        failed = !teamFailure && activity.outcome == Outcome.FAILED) { expanded = !expanded }
    // Primary failures have their own localized status below the turn.
    if (!teamFailure && activity.outcome == Outcome.FAILED && activity.failureCode != "unsupportedAttachment") {
        activity.failureMessage?.let { reason ->
            SelectionContainer {
                Text(reason, Modifier.status(), color = MaterialTheme.colorScheme.error, fontSize = 14.sp)
            }
        }
    }
    val visible = when {
        expanded -> activity.items
        live -> activity.items.filter { it is ToolStep && it.state == State.WAITING }
        else -> emptyList()
    }
    if (visible.isEmpty()) return
    HorizontalDivider(color = TalosColors.line)
    val inspected = remember { mutableStateMapOf<String, Boolean>() }
    Column {
        for (group in groupedItems(visible, inspected.keys)) {
            when (val item = group.first()) {
                is ActivityItem.Commentary -> AssistantMarkdown(item.text)
                is ActivityItem.Summary -> Detail(stringResource(R.string.execution_summary), item.text)
                is ActivityItem.Reasoning -> Detail(
                    stringResource(if (item.thinking) R.string.execution_thinking else R.string.execution_thought),
                    item.text, item.thinking, Icons.Outlined.Psychology,
                )
                is ToolStep -> key(item.callId) {
                    if (group.size > 1) {
                        CompletedTools(group.filterIsInstance<ToolStep>(), files)
                    } else {
                        ToolRow(item, item.callId in inspected, files) {
                            if (inspected.remove(item.callId) == null) inspected[item.callId] = true
                        }
                    }
                }
            }
        }
    }
}

// Keep inspected and nonterminal calls separate while adjacent successes coalesce.
internal fun groupedItems(items: List<ActivityItem>, inspected: Set<String>): List<List<ActivityItem>> = buildList {
    var start = 0
    for ((index, item) in items.withIndex()) {
        if (item is ToolStep && item.state == State.COMPLETED && item.callId !in inspected) continue
        if (index > start) add(items.subList(start, index))
        add(listOf(item))
        start = index + 1
    }
    if (start < items.size) add(items.subList(start, items.size))
}

@Composable
private fun Detail(title: String, body: String?, active: Boolean = false, icon: ImageVector? = null) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    Disclosure(title, expanded, enabled = body != null, active = active, icon = icon) { expanded = !expanded }
    if (expanded && body != null) Column(Modifier.padding(start = 20.dp, bottom = 6.dp)) { AssistantMarkdown(body) }
}

private fun category(tool: String) = when (tool.lowercase()) {
    "bash", "shell", "exec", "command" -> R.string.execution_commands
    "read" -> R.string.execution_read
    "edit", "write" -> R.string.execution_edit
    "grep", "glob", "search" -> R.string.execution_search
    "webfetch", "websearch", "web_fetch", "web_search" -> R.string.execution_web
    "toolsearch", "tool_search" -> R.string.execution_lookup
    else -> R.string.execution_other
}

private fun toolIcon(tool: String) = when (category(tool)) {
    R.string.execution_commands -> Icons.Outlined.Terminal
    R.string.execution_read -> Icons.Outlined.Description
    R.string.execution_edit -> Icons.Outlined.Edit
    R.string.execution_search -> Icons.Outlined.Search
    R.string.execution_web -> Icons.Outlined.Language
    R.string.execution_lookup -> Icons.AutoMirrored.Outlined.ManageSearch
    else -> Icons.Outlined.Build
}

@Composable
private fun CompletedTools(steps: List<ToolStep>, files: @Composable (List<Attachment>) -> Unit) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    val categories = steps.map { category(it.tool) }.distinct()
    val icon = if (categories.size == 1) toolIcon(steps.first().tool) else Icons.Outlined.Build
    val labels = categories.map { stringResource(it) }
    val title = (labels + pluralStringResource(R.plurals.execution_tools, steps.size, steps.size)).joinToString(" · ")
    Disclosure(title, expanded, icon = icon) { expanded = !expanded }
    if (expanded) Column(Modifier.padding(start = 14.dp)) {
        for (step in steps) key(step.callId) {
            var open by rememberSaveable { mutableStateOf(false) }
            ToolRow(step, open, files) { open = !open }
        }
    }
}

@Composable
private fun ToolRow(step: ToolStep, expanded: Boolean, files: @Composable (List<Attachment>) -> Unit, toggle: () -> Unit) {
    val state = stringResource(when (step.state) {
        State.COMPLETED -> R.string.execution_completed
        State.RUNNING -> R.string.execution_running
        State.WAITING -> R.string.execution_waiting
        State.QUEUED -> R.string.execution_queued
        State.CANCELLED -> R.string.execution_cancelled
        State.FAILED -> R.string.execution_failed
        State.UNKNOWN -> R.string.execution_unknown
    })
    val name = step.tool.ifBlank { stringResource(R.string.execution_tool) }
    val target = when (category(step.tool)) {
        R.string.execution_edit, R.string.execution_read -> step.input?.substringAfterLast('/')
        R.string.execution_lookup, R.string.execution_search, R.string.execution_web -> step.input
        else -> null
    }
    val label = listOfNotNull(name, state, durationLabel(step.durationMs), target).joinToString(" · ")
    val hasDetails = step.input != null || step.output != null || step.exitCode != null || step.attachments.isNotEmpty()
    Disclosure(label, expanded, hasDetails, step.state == State.RUNNING || step.state == State.WAITING,
        step.state == State.FAILED, toolIcon(step.tool), toggle)
    if (expanded && hasDetails) {
        SelectionContainer {
            Column(Modifier.padding(start = 12.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(5.dp)) {
                step.input?.let {
                    Text(stringResource(R.string.execution_input), color = TalosColors.muted, fontSize = 12.sp)
                    CodeBlock(it)
                }
                step.exitCode?.let {
                    Text(stringResource(R.string.execution_exit, it), color = TalosColors.dim, fontSize = 13.sp)
                }
                step.output?.let {
                    ToolResult(step, it)
                }
            }
        }
        files(step.attachments)
    }
}

@Composable
internal fun ReplyFooter(text: String, info: ReplyInfo, onFork: (() -> Unit)? = null, compact: Boolean = false) {
    val metrics = listOfNotNull(
        info.tokensPerSecond?.let { "${DecimalFormat("0.##").format(it)} tokens/s" },
        info.totalTokens?.takeIf { it > 0 }?.let { "${compactTokens(it)} tokens" },
        info.rounds?.takeIf { it > 0 }?.let { pluralStringResource(R.plurals.execution_rounds, it.toInt(), it) },
        info.calls?.takeIf { it > 0 || (info.rounds ?: 0) > 0 }?.let { pluralStringResource(R.plurals.execution_tools, it.toInt(), it) },
        info.errors?.takeIf { it > 0 || (info.rounds ?: 0) > 0 }?.let { pluralStringResource(R.plurals.execution_errors, it.toInt(), it) },
    )
    if (!compact && metrics.isNotEmpty()) {
        HorizontalDivider(color = TalosColors.line)
        val style = LocalTextStyle.current.copy(fontSize = 12.sp)
        val measurer = rememberTextMeasurer()
        val hasError = (info.errors ?: 0) > 0
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val visible = fittingMetrics(metrics, hasError) { candidate ->
                measurer.measure(candidate, style, softWrap = false).size.width <= constraints.maxWidth
            }
            if (visible.isNotEmpty()) {
                val error = MaterialTheme.colorScheme.error
                Text(buildAnnotatedString {
                    append(visible)
                    if (hasError) addStyle(SpanStyle(color = error), length - metrics.last().length, length)
                }, style = style, color = TalosColors.muted, softWrap = false)
            }
        }
    }
    Row(verticalAlignment = Alignment.CenterVertically) {
        CopyButton(text, R.string.execution_copy_reply)
        if (!compact) for ((icon, label) in listOf(Icons.Outlined.ThumbUp to R.string.execution_helpful,
            Icons.Outlined.ThumbDown to R.string.execution_unhelpful)) {
            IconButton(enabled = false, onClick = {}) {
                Icon(icon, stringResource(label), Modifier.size(17.dp), tint = TalosColors.muted)
            }
        }
        if (onFork != null) IconButton(onClick = onFork) {
            Icon(Icons.AutoMirrored.Outlined.CallSplit, stringResource(R.string.session_fork), Modifier.size(17.dp), tint = TalosColors.muted)
        }
        info.completedAtMs?.let {
            Text(DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(it)), color = TalosColors.muted, fontSize = 12.sp)
        }
    }
}

// Keep nonzero errors visible even when lower-priority counts no longer fit.
internal fun fittingMetrics(metrics: List<String>, hasError: Boolean, fits: (String) -> Boolean): String {
    for (count in metrics.size downTo 1) {
        val values = if (hasError) metrics.take(count - 1) + metrics.last() else metrics.take(count)
        val candidate = values.joinToString("  ·  ")
        if (fits(candidate)) return candidate
    }
    return ""
}

internal fun compactTokens(count: Long): String = when {
    count >= 1_000_000 -> String.format(Locale.US, "%.1fm", count / 1_000_000.0)
    count >= 1_000 -> String.format(Locale.US, "%.1fk", count / 1_000.0)
    else -> count.toString()
}

@Composable
private fun ToolResult(step: ToolStep, output: String) {
    val type = category(step.tool)
    val label = when (type) {
        R.string.execution_edit -> R.string.execution_diff
        R.string.execution_read -> R.string.execution_file
        R.string.execution_search -> R.string.execution_matches
        R.string.execution_web -> R.string.execution_links
        R.string.execution_lookup -> R.string.execution_guidance
        else -> R.string.execution_output
    }
    Text(stringResource(label), color = TalosColors.muted, fontSize = 12.sp)
    when (type) {
        R.string.execution_lookup -> AssistantMarkdown(output)
        R.string.execution_search -> Text(output, fontFamily = FontFamily.Monospace,
            color = TalosColors.ink, fontSize = 13.sp, lineHeight = 19.sp)
        R.string.execution_web -> {
            val link = TextLinkStyles(SpanStyle(color = TalosColors.blue))
            Text(buildAnnotatedString {
                output.lines().forEachIndexed { index, line ->
                    if (index != 0) append('\n')
                    if (isWebLink(line)) withLink(LinkAnnotation.Url(line, link)) { append(line) }
                    else append(line)
                }
            }, color = TalosColors.dim, fontSize = 14.sp)
        }
        R.string.execution_edit -> {
            val changes = step.input?.let { output.removePrefix("$it\n") } ?: output
            val added = TalosColors.green
            val removed = MaterialTheme.colorScheme.error
            CodeBlock(changes, buildAnnotatedString {
                changes.lines().forEachIndexed { index, line ->
                    if (index != 0) append('\n')
                    val color = when {
                        line.startsWith("+ ") -> added
                        line.startsWith("- ") -> removed
                        else -> null
                    }
                    if (color == null) append(line)
                    else withStyle(SpanStyle(color = color, background = color.copy(alpha = 0.1f))) { append(line) }
                }
            })
        }
        R.string.execution_read -> {
            val offset = step.fileOffset
            if (offset == null || '\n' !in output) CodeBlock(output)
            else {
                val path = output.substringBefore('\n')
                if (step.input != path) CodeBlock(path)
                val body = output.substringAfter('\n').removeSuffix("\n")
                val lines = body.lines()
                val width = (offset + lines.size).toString().length
                val numbered = lines.mapIndexed { index, line ->
                    if (index == lines.lastIndex && line == "…") line
                    else (offset + index + 1).toString().padStart(width) + "  " + line
                }
                CodeBlock(body, AnnotatedString(numbered.joinToString("\n")))
            }
        }
        else -> CodeBlock(output)
    }
}

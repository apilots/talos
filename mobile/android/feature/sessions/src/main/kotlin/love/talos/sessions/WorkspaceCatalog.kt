package love.talos.sessions

import android.app.DatePickerDialog
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.Alignment
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import love.talos.ui.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import love.talos.sdk.*
import love.talos.ui.TalosColors
import java.time.LocalDate
import java.time.ZoneId

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun WorkspaceDetail(
    title: String, dismiss: () -> Unit, locked: Boolean = false, content: @Composable ColumnScope.() -> Unit,
) {
    val busy by rememberUpdatedState(locked)
    val sheet = rememberModalBottomSheetState(confirmValueChange = { !busy || it != SheetValue.Hidden })
    ModalBottomSheet(onDismissRequest = { if (!busy) dismiss() }, sheetState = sheet, containerColor = TalosColors.panel) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row {
                Text(title, Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                IconButton(dismiss, enabled = !locked) { Icon(Icons.Default.Close, stringResource(R.string.attach_close)) }
            }
            content()
        }
    }
}

@Composable
internal fun WorkspaceSearch(
    query: String, prompt: Int = R.string.workspace_search, trailing: @Composable () -> Unit = {}, change: (String) -> Unit,
) {
    Row(Modifier.fillMaxWidth().padding(top = 5.dp, bottom = 12.dp).heightIn(min = 44.dp)
        .background(TalosColors.panel, RoundedCornerShape(16.dp)).padding(start = 14.dp),
        horizontalArrangement = Arrangement.spacedBy(9.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Default.Search, null, Modifier.size(20.dp), tint = TalosColors.muted)
        BasicTextField(query, change, Modifier.weight(1f).padding(vertical = 9.dp), singleLine = true,
            textStyle = MaterialTheme.typography.bodyLarge.copy(color = TalosColors.ink, letterSpacing = 0.sp),
            cursorBrush = SolidColor(TalosColors.blue), decorationBox = { field ->
                Box {
                    if (query.isEmpty()) Text(stringResource(prompt), color = TalosColors.muted, fontSize = 16.sp)
                    field()
                }
            })
        if (query.isNotEmpty()) IconButton({ change("") }) {
            Icon(Icons.Default.Close, stringResource(R.string.workspace_clear_search), Modifier.size(18.dp))
        }
        trailing()
    }
}

internal class MemoryControls {
    var tab by mutableIntStateOf(0)
    var date by mutableStateOf<LocalDate?>(null)
    val labels = listOf(R.string.workspace_all, R.string.workspace_preference, R.string.workspace_decision,
        R.string.workspace_fact, R.string.workspace_task, R.string.workspace_episode)
}

@Composable
internal fun MemoryMenu(controls: MemoryControls) {
    val context = LocalContext.current
    var menu by remember { mutableStateOf(false) }
    Box {
        IconButton({ menu = true }) {
            Icon(Icons.Default.FilterList, stringResource(R.string.workspace_filter_memory))
        }
        DropdownMenu(menu, { menu = false }, containerColor = TalosColors.panel) {
            controls.labels.forEachIndexed { index, title ->
                DropdownMenuItem({ Text(stringResource(title)) }, { controls.tab = index; menu = false },
                    trailingIcon = { if (index == controls.tab) Icon(Icons.Default.Check, null) })
            }
            HorizontalDivider()
            DropdownMenuItem({ Text(stringResource(R.string.workspace_date)) }, {
                menu = false
                val initial = controls.date ?: LocalDate.now()
                DatePickerDialog(context, { _, year, month, day -> controls.date = LocalDate.of(year, month + 1, day) },
                    initial.year, initial.monthValue - 1, initial.dayOfMonth).show()
            }, leadingIcon = { Icon(Icons.Default.DateRange, null) })
            DropdownMenuItem({ Text(stringResource(R.string.workspace_clear_filters)) },
                { controls.tab = 0; controls.date = null; menu = false })
        }
    }
}

@Composable
internal fun WorkspaceMemories(gateway: Gateway, computer: String, state: WorkspaceActions, controls: MemoryControls) {
    val scope = rememberCoroutineScope()
    var query by remember { mutableStateOf("") }
    val tab = controls.tab
    val labels = controls.labels
    val date = controls.date
    WorkspaceSearch(query, R.string.workspace_find_memory) { query = it }
    if (tab != 0 || date != null) Row(Modifier.horizontalScroll(rememberScrollState())) {
        if (tab != 0) TextButton({ controls.tab = 0 }) {
            Icon(Icons.Default.Close, null, Modifier.size(18.dp))
            Text(stringResource(labels[tab]))
        }
        if (date != null) TextButton({ controls.date = null }) {
            Icon(Icons.Default.Close, stringResource(R.string.workspace_clear_date), Modifier.size(18.dp))
            Text(date.toString())
        }
    }
    val filter = memoryFilter(query, MemoryKind.entries.getOrNull(tab - 1), date, ZoneId.systemDefault())
    var selected by remember(filter) { mutableStateOf<WorkspaceMemory?>(null) }
    var fullDay by remember(selected) { mutableStateOf<String?>(null) }
    var available by remember(filter) { mutableStateOf(emptyList<WorkspaceMemory>()) }
    WorkspaceList(state, filter, { item: WorkspaceMemory -> item.id }, group = { it.sourceDate },
        onLoaded = { entries ->
            available = entries
            if (entries.none { it.id == selected?.id }) selected = null
        },
        emptyLabel = if (filter == MemoryFilter()) R.string.workspace_empty else R.string.workspace_no_matches, load = { cursor ->
        if (filter.query.isNotBlank() && cursor == null) delay(300)
        gateway.memories(filter, cursor)
    }) { item ->
        WorkspaceRow(item.title, memoryMetadata(item, labels)) {
            state.run(scope, mutation = false) {
                val detail = gateway.memory(item)
                if (item in available) selected = detail
            }
        }
    }
    selected?.let { item ->
        WorkspaceDetail(item.title, { selected = null }) {
            Text(memoryMetadata(item, labels) + " · " + item.sourceDate, color = TalosColors.muted)
            SelectionContainer { Text(item.text) }
            val body = fullDay
            if (body == null) {
                OutlinedButton({
                    state.run(scope, mutation = false) { fullDay = gateway.memoryDay(item) }
                }, enabled = !state.busy) { Text(stringResource(R.string.workspace_day) + " · " + computer) }
                if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                if (state.notice != 0) Text(stringResource(state.notice))
            } else {
                HorizontalDivider()
                val lines = remember(body) { dayMemoryLines(body) }
                if (lines.isEmpty()) Text(stringResource(R.string.workspace_empty))
                SelectionContainer {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        for (line in lines) {
                            if (line.startsWith("### ")) Text(line.drop(4), style = MaterialTheme.typography.titleMedium)
                            else Text(line, color = TalosColors.dim)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun memoryMetadata(item: WorkspaceMemory, labels: List<Int>): String {
    val importance = when (item.importance) {
        "high" -> R.string.workspace_high
        "low" -> R.string.workspace_low
        else -> R.string.workspace_normal
    }
    return stringResource(labels[item.kind.ordinal + 1]) + " · " + stringResource(importance)
}

internal fun memoryFilter(query: String, kind: MemoryKind?, date: LocalDate?, zone: ZoneId) =
    MemoryFilter(query.trim(), kind, date?.atStartOfDay(zone)?.toEpochSecond(),
        date?.plusDays(1)?.atStartOfDay(zone)?.toEpochSecond()?.minus(1))

internal fun dayMemoryLines(text: String): List<String> {
    val lines = text.lines()
    val end = if (lines.firstOrNull() == "---") lines.indices.firstOrNull { it > 0 && lines[it] == "---" } else null
    val fields = listOf("Occurred At", "Kind", "Importance", "Durability", "Archived")
    return lines.drop((end ?: -1) + 1).filterNot { line ->
        line.isBlank() || line.startsWith("<!-- talos:dream-memory:") || line.startsWith("# Dream Memory ") ||
            line == "## Memories" || fields.any { line.startsWith("- **$it:**") }
    }
}

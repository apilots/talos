package love.talos.sessions

import android.app.DatePickerDialog
import android.text.format.Formatter
import androidx.compose.foundation.horizontalScroll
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
internal fun WorkspaceSearch(query: String, change: (String) -> Unit) {
    OutlinedTextField(query, change, Modifier.fillMaxWidth(), singleLine = true,
        placeholder = { Text(stringResource(R.string.workspace_search)) },
        leadingIcon = { Icon(Icons.Default.Search, null) },
        trailingIcon = {
            if (query.isNotEmpty()) IconButton({ change("") }) {
                Icon(Icons.Default.Close, stringResource(R.string.workspace_clear_search))
            }
        })
}

@Composable
internal fun WorkspaceMemories(gateway: Gateway, computer: String, state: WorkspaceActions) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var query by remember { mutableStateOf("") }
    var tab by remember { mutableIntStateOf(0) }
    var date by remember { mutableStateOf<LocalDate?>(null) }
    WorkspaceSearch(query) { query = it }
    val labels = listOf(R.string.workspace_all, R.string.workspace_preference, R.string.workspace_decision,
        R.string.workspace_fact, R.string.workspace_task, R.string.workspace_episode)
    WorkspaceTabs(labels, tab) { tab = it }
    Row {
        TextButton({
            val initial = date ?: LocalDate.now()
            DatePickerDialog(context, { _, year, month, day -> date = LocalDate.of(year, month + 1, day) },
                initial.year, initial.monthValue - 1, initial.dayOfMonth).show()
        }) {
            Icon(Icons.Default.DateRange, null)
            Text(date?.toString() ?: stringResource(R.string.workspace_date))
        }
        if (date != null) IconButton({ date = null }) { Icon(Icons.Default.Close, stringResource(R.string.workspace_clear_date)) }
        if (tab != 0 || date != null) TextButton({ tab = 0; date = null }) {
            Text(stringResource(R.string.workspace_clear_filters))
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
internal fun WorkspaceFiles(gateway: Gateway, state: WorkspaceActions) {
    var projects by remember { mutableStateOf(emptyList<SessionProject>()) }
    var projectId by remember { mutableStateOf<String?>(null) }
    var folders by remember { mutableStateOf(false) }
    var path by remember { mutableStateOf<String?>(null) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(lifecycle, state.revision) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            try {
                projects = gateway.projects()
            } catch (failure: TalosException) {
                state.notice = workspaceFailure(failure)
                if (state.notice == R.string.workspace_forbidden) projects = emptyList()
            }
        }
    }
    Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        FilterChip(!folders && projectId == null, { folders = false; projectId = null },
            { Text(stringResource(R.string.workspace_personal)) })
        FilterChip(folders, { folders = true; path = null }, { Text(stringResource(R.string.workspace_folder)) })
        projects.forEach { project ->
            FilterChip(!folders && projectId == project.id, { folders = false; projectId = project.id }, { Text(project.name) })
        }
    }
    if (folders) {
        WorkspaceList(state, path, { entry: ProjectDirectory -> entry.path },
            load = { WorkspacePage(listOf(gateway.directory(path))) }) { entry ->
            SelectionContainer { Text(entry.path, color = TalosColors.muted) }
            entry.parent?.let { parent ->
                WorkspaceRow(stringResource(R.string.workspace_parent), icon = Icons.Default.ArrowUpward) { path = parent }
            }
            for (child in entry.children) {
                WorkspaceRow(child.substringAfterLast('/').ifEmpty { child }, icon = Icons.Default.Folder) { path = child }
            }
        }
        return
    }
    if (projectId != null) {
        val project = projects.singleOrNull { it.id == projectId }
        if (project == null) {
            Text(stringResource(R.string.workspace_forbidden))
            return
        }
        SelectionContainer { Text(project.directory, color = TalosColors.muted) }
    }
    var selected by remember(projectId) { mutableStateOf<Attachment?>(null) }
    WorkspaceList(state, projectId, { file: Attachment -> file.id }, onLoaded = { files ->
        if (files.none { it == selected }) selected = null
    }, load = {
        val page = gateway.computerFiles(projectId, it)
        WorkspacePage(page.files.filter { file -> file.projectId == projectId }, page.nextCursor)
    }) { file ->
        WorkspaceRow(file.filename, Formatter.formatShortFileSize(LocalContext.current, file.sizeBytes),
            if (file.isImage) Icons.Default.Image else Icons.Default.Description) { selected = file }
    }
    selected?.let { file ->
        AttachmentDialog(file, listOf(file).filter { it.isImage }, { gateway.loadAttachment(it, file.projectId) },
            { gateway.attachment(it, file.projectId) }, { selected = null })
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

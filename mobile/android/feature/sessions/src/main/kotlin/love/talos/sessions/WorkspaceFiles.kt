package love.talos.sessions

import android.text.format.Formatter
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import love.talos.sdk.*
import love.talos.ui.TalosColors
import love.talos.ui.stringResource

@Composable
internal fun WorkspaceFiles(
    gateway: Gateway, computer: String, state: WorkspaceActions,
    onInsert: suspend (Attachment, SessionSummary?, SessionProject?) -> Unit,
) {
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
    var menu by remember { mutableStateOf(false) }
    val project = projects.singleOrNull { it.id == projectId }
    Box {
        Row(Modifier.fillMaxWidth().clickable { menu = true }.heightIn(min = 48.dp).padding(horizontal = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            val title = when {
                folders -> stringResource(R.string.workspace_folder)
                projectId == null -> stringResource(R.string.workspace_personal)
                else -> project?.name ?: stringResource(R.string.workspace_projects)
            }
            Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                Text(title, Modifier.weight(1f, fill = false), maxLines = 1, overflow = TextOverflow.Ellipsis)
                Icon(Icons.Default.KeyboardArrowDown, null, Modifier.size(18.dp))
            }
            Text(computer, Modifier.weight(1f), maxLines = 1, color = TalosColors.muted, fontSize = 14.sp,
                textAlign = androidx.compose.ui.text.style.TextAlign.End, overflow = TextOverflow.Ellipsis)
        }
        DropdownMenu(menu, { menu = false }, containerColor = TalosColors.panel) {
            DropdownMenuItem({ Text(stringResource(R.string.workspace_personal)) },
                { folders = false; projectId = null; menu = false })
            projects.forEach { item ->
                DropdownMenuItem({ Text(item.name) }, { folders = false; projectId = item.id; menu = false },
                    enabled = item.available, leadingIcon = { Icon(Icons.Default.Folder, null) })
            }
            HorizontalDivider()
            DropdownMenuItem({ Text(stringResource(R.string.workspace_folder)) },
                { folders = true; path = null; menu = false })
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
    if (projectId != null && project?.available != true) {
        Text(stringResource(R.string.workspace_forbidden))
        return
    }
    key(projectId) {
        var selected by remember { mutableStateOf<Attachment?>(null) }
        var inserting by remember { mutableStateOf(false) }
        var query by remember { mutableStateOf("") }
        var kind by remember { mutableIntStateOf(0) }
        FileSearch(query, { query = it }, kind) { kind = it }
        WorkspaceList(state, projectId, { file: Attachment -> file.id }, onLoaded = { files ->
            if (files.none { it == selected }) { selected = null; inserting = false }
        }, matches = { it.matchesFile(query, kind) }, load = {
            val files = linkedMapOf<String, Attachment>()
            val seen = mutableSetOf<String>()
            var cursor: String? = null
            do {
                val page = gateway.computerFiles(projectId, cursor)
                for (file in page.files) if (file.projectId == projectId) files.putIfAbsent(file.id, file)
                cursor = page.nextCursor
                check(cursor == null || cursor.isNotBlank() && seen.add(cursor))
            } while (cursor != null)
            WorkspacePage(files.values.toList())
        }) { file ->
            WorkspaceRow(file.filename, Formatter.formatShortFileSize(LocalContext.current, file.sizeBytes),
                if (file.isImage) Icons.Default.Image else Icons.Default.Description) { selected = file }
        }
        selected?.let { file ->
            if (inserting) FileDestinationPicker(file, projects, gateway, onInsert) { inserting = false }
            else AttachmentDialog(file, listOf(file).filter { it.isImage }, { gateway.loadAttachment(it, file.projectId) },
                { gateway.attachment(it, file.projectId) }, insert = { inserting = true }) { selected = null }
        }
    }
}

internal fun Attachment.matchesFile(query: String, kind: Int): Boolean {
    val term = query.trim()
    return (kind == 0 || isImage == (kind == 1)) &&
        (term.isBlank() || filename.contains(term, true) || mimeType.contains(term, true))
}

@Composable
internal fun FileSearch(query: String, change: (String) -> Unit, kind: Int, filter: (Int) -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val options = listOf(R.string.workspace_all, R.string.workspace_images, R.string.workspace_documents)
    WorkspaceSearch(query, R.string.workspace_find_file, trailing = {
        Box {
            IconButton({ menu = true }) {
                Icon(Icons.Default.FilterList, stringResource(options[kind]),
                    tint = if (kind == 0) TalosColors.muted else TalosColors.blue)
            }
            DropdownMenu(menu, { menu = false }, containerColor = TalosColors.panel) {
                options.forEachIndexed { index, label ->
                    DropdownMenuItem({ Text(stringResource(label)) }, { filter(index); menu = false },
                        trailingIcon = { if (index == kind) Icon(Icons.Default.Check, null) })
                }
            }
        }
    }, change = change)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FileDestinationPicker(
    file: Attachment, projects: List<SessionProject>, gateway: Gateway,
    insert: suspend (Attachment, SessionSummary?, SessionProject?) -> Unit, back: () -> Unit,
) {
    val state = remember { WorkspaceActions() }
    val scope = rememberCoroutineScope()
    val destinations = projects.filter { it.available && (file.projectId == null || it.id == file.projectId) }
    fun choose(session: SessionSummary?, project: SessionProject?) {
        if (state.busy) return
        state.busy = true
        state.notice = 0
        scope.launch {
            try {
                insert(file, session, project)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                state.notice = R.string.workspace_stage_failed
            } finally {
                state.busy = false
            }
        }
    }
    ModalBottomSheet(onDismissRequest = back, containerColor = TalosColors.panel,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.fillMaxWidth().heightIn(max = 640.dp).padding(horizontal = 22.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.workspace_insert), Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                IconButton(back, enabled = !state.busy) { Icon(Icons.Default.Close, stringResource(R.string.attach_close)) }
            }
            if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (state.notice != 0) Text(stringResource(state.notice), color = TalosColors.gold)
            WorkspaceList(state, file.id, { row: SessionSummary -> row.id },
                emptyLabel = null, prefix = {
                    if (file.projectId == null) item {
                        WorkspaceRow(stringResource(R.string.chat_new), icon = Icons.Default.Add) { choose(null, null) }
                    }
                    items(destinations.size) { index ->
                        val project = destinations[index]
                        WorkspaceRow(stringResource(R.string.workspace_project_chat, project.name),
                            project.directory, Icons.Default.Folder) { choose(null, project) }
                    }
                },
                matches = { row -> if (row.projectId == null) file.projectId == null else destinations.any { it.id == row.projectId } },
                load = { cursor ->
                    val page = gateway.allRecent(cursor)
                    WorkspacePage(page.sessions, page.nextCursor)
                }) { row ->
                val project = destinations.singleOrNull { it.id == row.projectId }
                WorkspaceRow(row.title.ifBlank { row.id }, project?.name.orEmpty()) { choose(row, project) }
            }
        }
    }
}

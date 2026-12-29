package love.talos.sessions

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import love.talos.ui.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import love.talos.sdk.*
import love.talos.ui.TalosColors

private enum class Destination(val title: Int, val icon: ImageVector) {
    PROJECTS(R.string.workspace_projects, Icons.Default.Folder),
    AUTOMATION(R.string.workspace_automation, Icons.Default.Schedule),
    PLUGINS(R.string.workspace_plugins, Icons.Default.Extension),
    MEMORY(R.string.workspace_memories, Icons.Default.History),
    FILES(R.string.workspace_files, Icons.Default.Description),
}

@Composable
fun WorkspaceScreen(
    gateway: Gateway,
    computer: String,
    onOpen: (SessionSummary) -> Unit,
    onProjects: () -> Unit,
    onBack: () -> Unit,
) = key(gateway) {
    var section by remember { mutableStateOf<Destination?>(null) }
    val state = remember(section) { WorkspaceActions() }
    val back = { if (section == null) onBack() else section = null }
    BackHandler { back() }
    Column(Modifier.fillMaxSize().safeDrawingPadding().imePadding().padding(horizontal = 16.dp)) {
        Row(Modifier.fillMaxWidth().heightIn(min = 64.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.chat_back)) }
            Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                Text(stringResource(section?.title ?: R.string.workspace_title), style = MaterialTheme.typography.titleMedium)
                Text(computer, color = TalosColors.muted, style = MaterialTheme.typography.bodySmall,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (section == null) Spacer(Modifier.size(48.dp)) else {
                IconButton({ state.refresh() }, enabled = !state.busy) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.workspace_refresh))
                }
            }
        }
        if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        if (state.notice != 0) TextButton({ state.notice = 0 }) { Text(stringResource(state.notice)) }
        when (section) {
            null -> LazyColumn {
                items(Destination.entries) { destination ->
                    WorkspaceRow(stringResource(destination.title), icon = destination.icon) {
                        if (destination == Destination.PROJECTS) onProjects() else section = destination
                    }
                }
            }
            Destination.AUTOMATION -> WorkspaceAutomation(gateway, computer, state, onOpen)
            Destination.PLUGINS -> WorkspacePlugins(gateway, computer, state)
            Destination.MEMORY -> WorkspaceMemories(gateway, computer, state)
            Destination.FILES -> WorkspaceFiles(gateway, state)
            Destination.PROJECTS -> Unit
        }
    }
}

internal class WorkspaceActions {
    var revision by mutableIntStateOf(0)
    var notice by mutableIntStateOf(0)
    var busy by mutableStateOf(false)
    fun refresh() {
        notice = 0
        revision++
    }

    fun run(scope: kotlinx.coroutines.CoroutineScope, mutation: Boolean = true, operation: suspend () -> Unit) {
        if (busy) return
        busy = true
        notice = 0
        scope.launch {
            try {
                operation()
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                notice = workspaceFailure(error, mutation)
            } finally {
                busy = false
                if (mutation) revision++
            }
        }
    }
}

internal fun workspaceFailure(error: Exception, mutation: Boolean = false) = when ((error as? TalosException)?.reason) {
    TalosException.Reason.FORBIDDEN, TalosException.Reason.UNAUTHORIZED -> R.string.workspace_forbidden
    else -> if (mutation) R.string.workspace_unconfirmed else R.string.workspace_error
}

@Composable
internal fun WorkspaceRow(
    title: String, subtitle: String = "", icon: ImageVector? = null, status: String = "", onClick: () -> Unit,
) {
    Row(Modifier.fillMaxWidth().clickable(onClick = onClick).heightIn(min = 68.dp).padding(vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        if (icon != null) Icon(icon, null, tint = TalosColors.blue)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(title, maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleSmall)
            if (subtitle.isNotBlank()) Text(subtitle, maxLines = 2, overflow = TextOverflow.Ellipsis,
                color = TalosColors.muted, style = MaterialTheme.typography.bodySmall)
        }
        if (status.isNotEmpty()) Text(status, style = MaterialTheme.typography.labelSmall, color = TalosColors.dim)
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = TalosColors.muted)
    }
}

@Composable
internal fun WorkspaceTabs(labels: List<Int>, index: Int, enabled: Boolean = true, select: (Int) -> Unit) {
    Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        labels.forEachIndexed { i, label ->
            FilterChip(i == index, { select(i) }, { Text(stringResource(label)) }, enabled = enabled)
        }
    }
}

@Composable
internal fun <T> WorkspaceList(
    state: WorkspaceActions,
    filter: Any?,
    id: (T) -> Any,
    poll: Boolean = false,
    group: ((T) -> String)? = null,
    onLoaded: (List<T>) -> Unit = {},
    matches: ((T) -> Boolean)? = null,
    emptyLabel: Int = R.string.workspace_empty,
    load: suspend (String?) -> WorkspacePage<T>,
    row: @Composable (T) -> Unit,
) = key(filter) {
    var items by remember { mutableStateOf(emptyList<T>()) }
    var pages by remember { mutableIntStateOf(1) }
    var more by remember { mutableStateOf(false) }
    var error by remember { mutableIntStateOf(0) }
    var loading by remember { mutableStateOf(true) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(state.revision, pages, lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            do {
                loading = true
                error = 0
                try {
                    // Replace the complete visible range together when a record changes pages.
                    val next = linkedMapOf<Any, T>()
                    val seen = mutableSetOf<String>()
                    var cursor: String? = null
                    for (page in 1..pages) {
                        val result = load(cursor)
                        ensureActive()
                        for (item in result.items) next.putIfAbsent(id(item), item)
                        cursor = result.nextCursor
                        if (cursor == null) break
                        check(seen.add(cursor))
                    }
                    val loaded = next.values.toList()
                    items = if (group == null) loaded else loaded.sortedByDescending(group)
                    onLoaded(items)
                    more = cursor != null
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    error = workspaceFailure(e)
                    // A denied refresh invalidates previously visible records and any open detail.
                    if (error == R.string.workspace_forbidden || poll) {
                        items = emptyList()
                        onLoaded(items)
                        more = false
                    }
                } finally {
                    loading = false
                }
                if (poll) delay(20_000)
            } while (poll)
        }
    }
    if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
    if (error != 0) TextButton({ state.refresh() }) {
        Text(stringResource(error) + " " + stringResource(R.string.chat_retry))
    }
    val visible = if (matches == null) items else items.filter(matches)
    LazyColumn(Modifier.fillMaxWidth(), contentPadding = PaddingValues(bottom = 24.dp)) {
        if (!loading && error == 0 && visible.isEmpty()) item {
            Text(stringResource(emptyLabel), Modifier.padding(vertical = 24.dp), color = TalosColors.muted)
        }
        items(visible.size) { index ->
            val item = visible[index]
            if (group != null && (index == 0 || group(item) != group(visible[index - 1]))) {
                Text(group(item), Modifier.padding(top = 14.dp, bottom = 5.dp),
                    style = MaterialTheme.typography.labelMedium, color = TalosColors.muted)
            }
            row(item)
        }
        if (more) item {
            TextButton({ pages++ }, enabled = !loading && error == 0 && !state.busy) {
                Text(stringResource(R.string.workspace_more))
            }
        }
    }
}

@Composable
internal fun WorkspaceConfirm(title: String, message: String, dismiss: () -> Unit, confirm: () -> Unit) {
    AlertDialog(onDismissRequest = dismiss, title = { Text(title) }, text = { Text(message) },
        confirmButton = { TextButton(confirm) { Text(stringResource(R.string.workspace_confirm)) } },
        dismissButton = { TextButton(dismiss) { Text(stringResource(R.string.workspace_cancel)) } })
}

package love.talos.home

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.*
import love.talos.sdk.SessionSummary
import love.talos.sdk.TalosException

data class HomeSource(
    val id: String,
    val name: String,
    val rows: List<SessionSummary>,
    val projects: ProjectState,
    val loading: Boolean,
    val failed: Boolean,
    val more: Boolean,
    val refresh: () -> Unit,
    val next: () -> Unit,
    val open: (SessionSummary) -> Unit,
    val online: Boolean = true,
    val containsMessage: (suspend (String, String) -> Boolean)? = null,
    val messageHits: Set<String> = emptySet(),
)

enum class HomeFilter(val label: Int) {
    RECENT(R.string.home_recent), ORDINARY(R.string.home_ordinary), PROJECTS(R.string.home_projects),
    WAITING(R.string.home_waiting), ACTIVE(R.string.home_active),
}

internal fun HomeSource.matches(query: String, filter: HomeFilter): List<SessionSummary> {
    val term = query.trim()
    val names = projects.rows.associateBy { it.id }
    val hostMatches = term.isEmpty() || name.contains(term, true) || id.contains(term, true)
    return rows.filter { row ->
        val project = names[row.projectId]
        val context = row.id in messageHits || hostMatches || row.title.contains(term, true) || project?.name?.contains(term, true) == true ||
            project?.directory?.contains(term, true) == true
        context && when (filter) {
            HomeFilter.RECENT -> true
            HomeFilter.ORDINARY -> row.projectId == null
            HomeFilter.PROJECTS -> row.projectId != null
            HomeFilter.WAITING -> row.waitingForInput
            HomeFilter.ACTIVE -> row.hasActiveTurn && !row.waitingForInput
        }
    }
}

@Composable
internal fun HomeSource.searchHistory(term: String, filter: HomeFilter, submission: Int): HomeSource {
    val lookup = containsMessage ?: return this
    if (!online || submission == 0 || term.isBlank()) return this
    val checked = remember(submission, term, filter, id) { mutableMapOf<String, Boolean>() }
    var hits by remember(submission, term, filter, id) { mutableStateOf(emptySet<String>()) }
    var scanning by remember(submission, term, filter, id) { mutableStateOf(true) }
    var error by remember(submission, term, filter, id) { mutableStateOf(false) }
    LaunchedEffect(submission, term, filter, id, rows, loading, failed, more) {
        if (loading || failed) return@LaunchedEffect
        scanning = true
        error = false
        try {
            val known = matches(term, filter).mapTo(mutableSetOf()) { it.id }
            val remaining = matches("", filter).filterNot { it.id in known || it.id in checked }
            for (group in remaining.chunked(3)) {
                val found = coroutineScope {
                    group.map { row -> async { row.id to lookup(row.id, term) } }.awaitAll()
                }
                ensureActive()
                checked.putAll(found)
                hits = hits + found.filter { it.second }.map { it.first }
            }
            if (more) next() else scanning = false
        } catch (_: TalosException) {
            ensureActive()
            error = true
            scanning = false
        }
    }
    return copy(messageHits = hits, loading = loading || (scanning && !failed), failed = failed || error)
}

@Composable
internal fun FilterMenu(filter: HomeFilter, select: (HomeFilter) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        IconButton({ expanded = true }) {
            Icon(if (filter == HomeFilter.RECENT) Icons.Default.FilterList else Icons.Default.FilterAlt,
                stringResource(R.string.home_filter, stringResource(filter.label)))
        }
        DropdownMenu(expanded, { expanded = false }) {
            HomeFilter.entries.forEach { option ->
                DropdownMenuItem(text = { Text(stringResource(option.label)) }, onClick = {
                    expanded = false
                    select(option)
                }, leadingIcon = { if (filter == option) Icon(Icons.Default.Check, null) })
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ComputerChooser(
    sources: List<HomeSource>, allowAll: Boolean, switch: () -> Unit, select: (String?) -> Unit, close: () -> Unit,
    onRefresh: (() -> Unit)? = null,
) {
    var query by remember { mutableStateOf("") }
    var offlineId by remember { mutableStateOf<String?>(null) }
    val offline = sources.find { it.id == offlineId && !it.online }
    LaunchedEffect(offline) { if (offline == null) offlineId = null }
    if (offline != null) AlertDialog(
        onDismissRequest = { offlineId = null },
        title = { Text(stringResource(R.string.home_offline, offline.name)) },
        text = { Text(stringResource(R.string.home_offline_help)) },
        confirmButton = {
            TextButton({ offlineId = null; (onRefresh ?: offline.refresh)() }) {
                Text(stringResource(R.string.home_recheck))
            }
        },
        dismissButton = { TextButton({ offlineId = null }) { Text(stringResource(R.string.home_other)) } },
    )
    ModalBottomSheet(onDismissRequest = close) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp)) {
            Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                Text(stringResource(R.string.home_choose), Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                if (onRefresh != null) IconButton(onClick = onRefresh) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.home_refresh_devices))
                }
            }
            OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth().padding(vertical = 10.dp),
                placeholder = { Text(stringResource(R.string.home_find_device)) }, singleLine = true)
            LazyColumn(Modifier.fillMaxWidth().heightIn(max = 380.dp)) {
                if (allowAll) item {
                    TextButton({ select(null) }) { Text(stringResource(R.string.home_all)) }
                }
                items(sources.filter { it.id.contains(query.trim(), true) || it.name.contains(query.trim(), true) },
                    key = { it.id }) { host ->
                    TextButton({ if (host.online) select(host.id) else offlineId = host.id }) {
                        Icon(Icons.Default.LaptopMac, null)
                        Spacer(Modifier.width(12.dp))
                        Text(if (host.online) host.name else stringResource(R.string.home_offline, host.name))
                        if (host.online && host.failed) Text(" · " + stringResource(R.string.home_retry))
                    }
                }
                item { TextButton(switch) { Text(stringResource(R.string.home_directory)) } }
            }
        }
    }
}

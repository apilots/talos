package love.talos.sessions

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.selectable
import androidx.compose.ui.semantics.Role
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.outlined.TrackChanges
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.sp
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import love.talos.ui.stringResource
import love.talos.ui.TalosHeader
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

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WorkspaceScreen(
    gateway: Gateway,
    computer: String,
    section: WorkspaceTool,
    onOpen: (SessionSummary) -> Unit,
    onNew: (Mode) -> Unit,
    onInsert: suspend (Attachment, SessionSummary?, SessionProject?) -> Unit,
    onBack: () -> Unit,
) = key(gateway, section) {
    val state = remember { WorkspaceActions() }
    val memory = remember { MemoryControls() }
    BackHandler { onBack() }
    Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding().imePadding()) {
        TalosHeader(stringResource(section.title), stringResource(R.string.chat_back), onBack,
            computer.takeUnless { section == WorkspaceTool.FILES }) {
            if (section == WorkspaceTool.AUTOMATION) Box {
                var menu by remember { mutableStateOf(false) }
                IconButton({ menu = true }, enabled = !state.busy) {
                    Icon(Icons.Default.Add, stringResource(R.string.workspace_create))
                }
                DropdownMenu(menu, { menu = false }, containerColor = TalosColors.panel) {
                    DropdownMenuItem({ Text(stringResource(R.string.workspace_new_goal)) },
                        { menu = false; onNew(Mode.GOAL) }, leadingIcon = { Icon(Icons.Outlined.TrackChanges, null) })
                    DropdownMenuItem({ Text(stringResource(R.string.workspace_new_loop)) },
                        { menu = false; onNew(Mode.LOOP) }, leadingIcon = { Icon(Icons.Default.Repeat, null) })
                }
            } else if (section == WorkspaceTool.MEMORY) MemoryMenu(memory)
        }
        if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        if (state.notice != 0) TextButton({ state.notice = 0 }) { Text(stringResource(state.notice)) }
        PullToRefreshBox(false, { if (!state.busy) state.refresh() }, Modifier.fillMaxSize()) {
            Column(Modifier.fillMaxSize().padding(horizontal = 21.dp)) {
                when (section) {
                    WorkspaceTool.AUTOMATION -> WorkspaceAutomation(gateway, computer, state, onOpen)
                    WorkspaceTool.PLUGINS -> WorkspacePlugins(gateway, computer, state)
                    WorkspaceTool.MEMORY -> WorkspaceMemories(gateway, computer, state, memory)
                    WorkspaceTool.FILES -> WorkspaceFiles(gateway, computer, state, onInsert)
                    WorkspaceTool.PROJECTS, WorkspaceTool.DEVICES -> error("Handled by the app navigator")
                }
            }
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
        if (icon != null) Icon(icon, null, Modifier.size(42.dp)
            .background(TalosColors.blue.copy(alpha = .10f), RoundedCornerShape(13.dp)).padding(10.dp), tint = TalosColors.blue)
        val large = LocalDensity.current.fontScale >= 1.3f
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(title, maxLines = if (large) Int.MAX_VALUE else 2, overflow = TextOverflow.Ellipsis,
                fontSize = 16.sp, fontWeight = FontWeight.Medium)
            if (subtitle.isNotBlank()) Text(subtitle, maxLines = if (large) Int.MAX_VALUE else 2, overflow = TextOverflow.Ellipsis,
                color = TalosColors.muted, fontSize = 13.sp, lineHeight = 18.sp)
            if (large && status.isNotEmpty()) Text(status, fontSize = 13.sp, color = TalosColors.muted)
        }
        if (!large && status.isNotEmpty()) Text(status, fontSize = 13.sp, color = TalosColors.muted)
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, Modifier.size(17.dp), tint = TalosColors.muted)
    }
}

@Composable
internal fun WorkspaceTabs(labels: List<Int>, index: Int, enabled: Boolean = true, select: (Int) -> Unit) {
    Row(Modifier.fillMaxWidth().padding(bottom = 12.dp).height(IntrinsicSize.Min)
        .background(TalosColors.panel, RoundedCornerShape(12.dp)).padding(3.dp)) {
        labels.forEachIndexed { i, label ->
            val selected = i == index
            Box(Modifier.weight(1f).fillMaxHeight().heightIn(min = 40.dp)
                .background(if (selected) TalosColors.light else TalosColors.panel, RoundedCornerShape(10.dp))
                .selectable(selected, enabled, Role.Tab) { select(i) }.padding(horizontal = 4.dp, vertical = 5.dp),
                contentAlignment = Alignment.Center) {
                Text(stringResource(label), fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                    color = if (selected) TalosColors.ink else TalosColors.muted, textAlign = TextAlign.Center,
                    lineHeight = 17.sp, fontSize = 13.sp, letterSpacing = 0.sp)
            }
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
    emptyLabel: Int? = R.string.workspace_empty,
    prefix: androidx.compose.foundation.lazy.LazyListScope.() -> Unit = {},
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
        prefix()
        if (!loading && error == 0 && visible.isEmpty() && emptyLabel != null && !more) item {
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

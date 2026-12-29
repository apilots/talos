package love.talos.home

import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.pluralStringResource
import love.talos.ui.stringResource
import love.talos.ui.TalosHeader
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.SessionProject
import love.talos.ui.TalosColors

@Composable
internal fun ProjectShortcuts(state: ProjectState, actions: ProjectActions, refresh: () -> Unit) {
    Column {
        ProjectStatus(state, refresh)
        state.rows.take(3).forEach { ProjectRow(it, state, actions, compact = true) }
    }
}

@Composable
private fun ProjectStatus(state: ProjectState, refresh: () -> Unit) {
    if (!state.failed && !state.loading) return
    Row(Modifier.heightIn(min = 48.dp).padding(horizontal = 22.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (state.loading) {
            CircularProgressIndicator(Modifier.size(18.dp), color = TalosColors.dim, strokeWidth = 2.dp)
            Text(stringResource(R.string.project_loading), color = TalosColors.muted)
        } else {
            Text(stringResource(R.string.project_failed), Modifier.weight(1f), color = TalosColors.muted)
            TextButton(onClick = refresh) { Text(stringResource(R.string.home_retry)) }
        }
    }
}

@Composable
private fun ProjectRow(project: SessionProject, state: ProjectState, actions: ProjectActions, compact: Boolean) {
    val canRename = !compact && state.canEdit && project.available
    val stacked = !compact && LocalDensity.current.fontScale >= 1.3f
    @Composable fun Status() {
        if (!project.available) Text(stringResource(R.string.project_unavailable), color = TalosColors.muted, fontSize = 13.sp)
        Text(if (compact) project.sessionCount.toString() else pluralStringResource(R.plurals.project_count, project.sessionCount, project.sessionCount),
            color = TalosColors.muted, fontSize = 14.sp)
    }
    Row(
        Modifier.fillMaxWidth().combinedClickable(role = Role.Button,
            onLongClickLabel = if (canRename) stringResource(R.string.project_rename) else null,
            onLongClick = if (canRename) ({ actions.editProject(project) }) else null,
            onClick = { actions.openProject(project) })
            .heightIn(min = if (compact) 50.dp else 78.dp).padding(horizontal = 22.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Icon(Icons.Outlined.Folder, null,
            if (compact) Modifier else Modifier.size(42.dp).background(TalosColors.panel, RoundedCornerShape(14.dp)).padding(10.dp),
            tint = TalosColors.dim)
        Column(Modifier.weight(1f)) {
            Text(project.name, fontSize = 17.sp, fontWeight = FontWeight.Medium, color = TalosColors.ink,
                maxLines = if (stacked) Int.MAX_VALUE else 1, overflow = TextOverflow.Ellipsis)
            if (!compact) Text(project.directory, color = TalosColors.muted, fontSize = 13.sp,
                maxLines = if (stacked) Int.MAX_VALUE else 2, overflow = TextOverflow.Ellipsis)
            if (stacked) Status()
        }
        if (!stacked) Column(horizontalAlignment = Alignment.End) { Status() }
        if (!compact) IconButton(onClick = { actions.editProject(project) }, enabled = canRename) {
            Icon(Icons.Default.Edit, stringResource(R.string.project_rename), Modifier.size(19.dp))
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ProjectScreen(
    computer: String,
    state: ProjectState,
    actions: ProjectActions,
    refresh: () -> Unit,
    create: () -> Unit,
    search: () -> Unit,
    connection: () -> Unit,
    chats: @Composable () -> Unit,
) {
    val project = state.opened
    Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        TalosHeader(if (project == null) stringResource(R.string.project_list) else computer,
            stringResource(R.string.project_back), actions::leaveProject, if (project == null) computer else null) {
            if (project == null) IconButton(onClick = { actions.editProject(null) }, enabled = state.canEdit) {
                Icon(Icons.Default.Add, stringResource(R.string.project_add))
            } else {
                var menu by remember(project.id) { mutableStateOf(false) }
                IconButton({ menu = true }) {
                    Icon(Icons.Default.MoreHoriz, stringResource(R.string.project_actions),
                        Modifier.size(44.dp).background(TalosColors.light, CircleShape).padding(10.dp))
                }
                DropdownMenu(menu, { menu = false }, containerColor = TalosColors.panel) {
                    DropdownMenuItem({ Text(stringResource(R.string.project_rename)) },
                        { menu = false; actions.editProject(project) }, leadingIcon = { Icon(Icons.Default.Edit, null) },
                        enabled = state.canEdit && project.available)
                    DropdownMenuItem({ Text(stringResource(R.string.project_search_all)) },
                        { menu = false; search() }, leadingIcon = { Icon(Icons.Default.Search, null) })
                    DropdownMenuItem({ Text(stringResource(R.string.project_switch)) },
                        { menu = false; actions.showProjects() }, leadingIcon = { Icon(Icons.Outlined.Folder, null) })
                    DropdownMenuItem({ Text(computer, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                        { menu = false; connection() }, leadingIcon = { Icon(Icons.Default.LaptopMac, null) })
                }
            }
        }
        state.editor?.let { ProjectEditor(it, actions, state.canEdit) }
        ProjectStatus(state, refresh)
        if (project == null) PullToRefreshBox(false, refresh) {
            Column { ProjectCatalog(computer, state, actions) }
        }
        else {
            Column(Modifier.padding(start = 22.dp, end = 22.dp, top = 14.dp, bottom = 18.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(project.name, fontSize = 28.sp, fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Text(project.directory, fontSize = 14.sp, color = TalosColors.muted, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
            PullToRefreshBox(false, refresh, Modifier.weight(1f)) { chats() }
            if (project.available && state.canEdit) {
                Surface(onClick = create, shape = CircleShape, color = TalosColors.light, contentColor = TalosColors.ink,
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp)) {
                    Row(Modifier.heightIn(min = 52.dp).padding(horizontal = 16.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Default.Add, null)
                        Text(stringResource(R.string.project_new, project.name), maxLines = 2, overflow = TextOverflow.Ellipsis)
                    }
                }
            } else if (!state.loading) {
                Text(stringResource(R.string.project_check), Modifier.padding(20.dp), color = TalosColors.muted)
            }
        }
    }
}

@Composable
private fun ProjectCatalog(computer: String, state: ProjectState, actions: ProjectActions) {
    var query by remember(computer) { mutableStateOf("") }
    val search = query.trim()
    val matches = state.rows.filter { it.name.contains(search, true) || it.directory.contains(search, true) }
    OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp),
        placeholder = { Text(stringResource(R.string.project_search)) },
        leadingIcon = { Icon(Icons.Default.Search, null) }, singleLine = true, shape = CircleShape,
        trailingIcon = {
            if (query.isNotEmpty()) IconButton({ query = "" }) {
                Icon(Icons.Default.Cancel, stringResource(R.string.home_clear_search), tint = TalosColors.muted)
            }
        })
    LazyColumn(Modifier.fillMaxSize()) {
        if (matches.isNotEmpty()) item {
            Text(stringResource(R.string.project_mine), Modifier.padding(horizontal = 22.dp, vertical = 10.dp).semantics { heading() },
                color = TalosColors.muted, fontWeight = FontWeight.Medium, fontSize = 13.sp)
        }
        items(matches, key = { it.id }) { ProjectRow(it, state, actions, compact = false) }
        if (matches.isEmpty() && state.canEdit) item {
            Text(stringResource(if (search.isEmpty()) R.string.project_empty else R.string.project_no_matches),
                Modifier.padding(22.dp), color = TalosColors.muted)
        }
    }
}

package love.talos.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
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
        Row(
            Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = actions::showProjects)
                .heightIn(min = 48.dp).padding(horizontal = 22.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(stringResource(R.string.project_frequent), Modifier.weight(1f),
                color = TalosColors.muted, fontSize = 15.sp, fontWeight = FontWeight.Medium)
            Text(stringResource(R.string.project_all), color = TalosColors.muted, fontSize = 15.sp)
        }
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
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button) { actions.openProject(project) }
            .heightIn(min = if (compact) 50.dp else 78.dp).padding(horizontal = 22.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Icon(Icons.Outlined.Folder, null, tint = TalosColors.dim)
        Column(Modifier.weight(1f)) {
            Text(project.name, fontSize = 17.sp, fontWeight = FontWeight.Medium, color = TalosColors.ink,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (!compact) Text(project.directory, color = TalosColors.muted, fontSize = 13.sp, maxLines = 2,
                overflow = TextOverflow.Ellipsis)
        }
        Column(horizontalAlignment = Alignment.End) {
            if (!project.available) Text(stringResource(R.string.project_unavailable), color = TalosColors.muted, fontSize = 13.sp)
            Text(if (compact) project.sessionCount.toString() else pluralStringResource(R.plurals.project_count, project.sessionCount, project.sessionCount),
                color = TalosColors.muted, fontSize = 14.sp)
        }
        if (!compact) IconButton(onClick = { actions.editProject(project) }, enabled = state.canEdit && project.available) {
            Icon(Icons.Default.Edit, stringResource(R.string.project_rename), Modifier.size(19.dp))
        }
    }
}

@Composable
internal fun ProjectScreen(
    computer: String,
    state: ProjectState,
    actions: ProjectActions,
    refresh: () -> Unit,
    create: () -> Unit,
    chats: @Composable () -> Unit,
) {
    val project = state.opened
    Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = actions::leaveProject) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.project_back))
            }
            Column(Modifier.weight(1f)) {
                if (project == null) Text(stringResource(R.string.project_list), fontWeight = FontWeight.SemiBold)
                Text(computer, maxLines = 1, overflow = TextOverflow.Ellipsis, color = TalosColors.muted, fontSize = 14.sp)
            }
            IconButton(onClick = refresh, enabled = !state.loading) {
                Icon(Icons.Default.Refresh, stringResource(R.string.project_refresh))
            }
            if (project == null) IconButton(onClick = { actions.editProject(null) }, enabled = state.canEdit) {
                Icon(Icons.Default.Add, stringResource(R.string.project_add))
            }
        }
        ProjectStatus(state, refresh)
        if (project == null) ProjectCatalog(state, actions)
        else {
            Column(Modifier.padding(horizontal = 22.dp, vertical = 10.dp)) {
                Text(project.name, fontSize = 24.sp, fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Text(project.directory, fontSize = 14.sp, color = TalosColors.muted, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
            Box(Modifier.weight(1f)) { chats() }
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
private fun ProjectCatalog(state: ProjectState, actions: ProjectActions) {
    var query by remember(state.rows) { mutableStateOf("") }
    val search = query.trim()
    val matches = state.rows.filter { it.name.contains(search, true) || it.directory.contains(search, true) }
    OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp),
        placeholder = { Text(stringResource(R.string.project_search)) },
        leadingIcon = { Icon(Icons.Default.Search, null) }, singleLine = true, shape = CircleShape)
    LazyColumn(Modifier.fillMaxSize()) {
        items(matches, key = { it.id }) { ProjectRow(it, state, actions, compact = false) }
        if (matches.isEmpty() && state.canEdit) item {
            Text(stringResource(if (search.isEmpty()) R.string.project_empty else R.string.project_no_matches),
                Modifier.padding(22.dp), color = TalosColors.muted)
        }
    }
    state.editor?.let { ProjectEditor(it, actions, state.canEdit) }
}

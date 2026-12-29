package love.talos.home

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import love.talos.sdk.ProjectDirectory
import love.talos.ui.TalosColors

@Composable
internal fun ProjectEditor(edit: ProjectEdit, actions: ProjectActions, canEdit: Boolean) {
    val original = edit.original
    var name by remember { mutableStateOf(original?.name.orEmpty()) }
    var path by remember { mutableStateOf(original?.directory.orEmpty()) }
    var browsing by remember { mutableStateOf(false) }
    if (browsing) {
        DirectoryBrowser(actions, { browsing = false }) { path = it; browsing = false }
        return
    }
    val valid = if (original == null) path.isNotBlank() else name.isNotBlank() && name.trim() != original.name
    AlertDialog(
        onDismissRequest = actions::cancelEdit,
        title = { Text(stringResource(if (original == null) R.string.project_add else R.string.project_rename)) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (original == null) {
                    OutlinedTextField(path, { path = it }, singleLine = true, enabled = canEdit,
                        label = { Text(stringResource(R.string.project_path)) })
                    TextButton(onClick = { browsing = true }, enabled = canEdit) { Text(stringResource(R.string.project_browse)) }
                } else Text(path, color = TalosColors.muted)
                OutlinedTextField(name, { name = it }, singleLine = true, enabled = canEdit,
                    label = { Text(stringResource(if (original == null) R.string.project_optional else R.string.project_name)) })
                if (edit.saving) LinearProgressIndicator()
                edit.error?.let {
                    val message = when (it) {
                        ProjectError.DIRECTORY -> R.string.project_unreadable
                        ProjectError.DUPLICATE -> R.string.project_duplicate
                        ProjectError.UNCONFIRMED -> R.string.project_unknown
                    }
                    Text(stringResource(message), color = MaterialTheme.colorScheme.error)
                }
            }
        },
        confirmButton = {
            TextButton(onClick = { actions.saveProject(name, path) }, enabled = valid && canEdit) {
                Text(stringResource(R.string.project_save))
            }
        },
        dismissButton = {
            TextButton(onClick = actions::cancelEdit, enabled = !edit.saving) { Text(stringResource(R.string.home_cancel)) }
        },
    )
}

@Composable
private fun DirectoryBrowser(actions: ProjectActions, cancel: () -> Unit, choose: (String) -> Unit) {
    var path by remember { mutableStateOf<String?>(null) }
    var retry by remember { mutableIntStateOf(0) }
    var current by remember(path, retry) { mutableStateOf<ProjectDirectory?>(null) }
    var failed by remember(path, retry) { mutableStateOf(false) }
    LaunchedEffect(path, retry) {
        current = actions.browse(path)
        failed = current == null
    }
    val folder = current
    AlertDialog(
        onDismissRequest = cancel,
        title = { Text(stringResource(R.string.project_browse)) },
        text = {
            when {
                failed -> Column {
                    Text(stringResource(R.string.project_unreadable))
                    TextButton(onClick = { retry++ }) { Text(stringResource(R.string.home_retry)) }
                    if (path != null) TextButton(onClick = { path = null }) { Text(stringResource(R.string.project_root)) }
                }
                folder == null -> CircularProgressIndicator()
                else -> key(folder.path) {
                    LazyColumn(Modifier.heightIn(max = 390.dp)) {
                        item { Text(folder.path, color = TalosColors.muted) }
                        folder.parent?.let { parent ->
                            item { TextButton(onClick = { path = parent }) { Text(stringResource(R.string.project_parent)) } }
                        }
                        items(folder.children, key = { it }) { child ->
                            Surface(onClick = { path = child }, color = androidx.compose.ui.graphics.Color.Transparent) {
                                Row(Modifier.fillMaxWidth().heightIn(min = 48.dp),
                                    horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                                    Icon(Icons.Outlined.Folder, null)
                                    Text(child.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\'),
                                        maxLines = 2, overflow = TextOverflow.Ellipsis)
                                }
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(onClick = { folder?.let { choose(it.path) } }, enabled = folder != null) {
                Text(stringResource(R.string.project_select))
            }
        },
        dismissButton = { TextButton(onClick = cancel) { Text(stringResource(R.string.home_cancel)) } },
    )
}

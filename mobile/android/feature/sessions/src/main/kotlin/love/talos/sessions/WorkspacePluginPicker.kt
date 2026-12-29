package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import love.talos.sdk.PluginSkill
import love.talos.sdk.WorkspaceGateway
import love.talos.sdk.WorkspacePage
import love.talos.ui.TalosColors

internal fun insertPlugin(input: TextFieldValue, name: String): TextFieldValue {
    val before = input.text.take(input.selection.min)
    val after = input.text.drop(input.selection.max)
    val insertion = buildString {
        if (before.isNotEmpty() && !before.last().isWhitespace()) append(' ')
        append('$').append(name)
        if (after.firstOrNull()?.isWhitespace() != true) append(' ')
    }
    return TextFieldValue(before + insertion + after, TextRange(before.length + insertion.length))
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun WorkspacePluginPicker(gateway: WorkspaceGateway, onSelect: (String) -> Unit, onDismiss: () -> Unit) {
    val state = remember(gateway) { WorkspaceActions() }
    var query by remember(gateway) { mutableStateOf("") }
    ModalBottomSheet(onDismissRequest = onDismiss, containerColor = TalosColors.panel) {
        Column(Modifier.fillMaxWidth().fillMaxHeight(.8f).padding(horizontal = 20.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(stringResource(R.string.workspace_plugins), style = MaterialTheme.typography.titleLarge)
            WorkspaceSearch(query) { query = it }
            val term = query.trim()
            WorkspaceList(state, gateway, { item: PluginSkill -> item.name },
                matches = { it.name.contains(term, true) || it.label.contains(term, true) || it.summary.contains(term, true) },
                emptyLabel = if (term.isBlank()) R.string.workspace_empty else R.string.workspace_no_matches,
                load = { WorkspacePage(gateway.pluginSkills()) }) { item ->
                WorkspaceRow(item.label, item.summary) {
                    onSelect(item.name)
                    onDismiss()
                }
            }
        }
    }
}

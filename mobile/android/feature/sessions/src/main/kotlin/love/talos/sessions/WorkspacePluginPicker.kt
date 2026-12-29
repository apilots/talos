package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import love.talos.sdk.Gateway
import love.talos.sdk.PluginSkill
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
internal fun WorkspacePluginPicker(gateway: Gateway, onSelect: (String) -> Unit, onDismiss: () -> Unit) {
    val state = remember(gateway) { WorkspaceActions() }
    var query by remember { mutableStateOf("") }
    var catalog by remember(gateway, state.revision) { mutableStateOf<List<PluginSkill>?>(null) }
    ModalBottomSheet(onDismissRequest = onDismiss, containerColor = TalosColors.panel) {
        Column(Modifier.fillMaxWidth().fillMaxHeight(.8f).padding(horizontal = 20.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(stringResource(R.string.workspace_plugins), style = MaterialTheme.typography.titleLarge)
            WorkspaceSearch(query) { query = it }
            val term = query.trim()
            WorkspaceList(state, term, { item: PluginSkill -> item.name }, load = {
                val entries = catalog ?: gateway.pluginSkills().also { catalog = it }
                WorkspacePage(entries.filter {
                    it.name.contains(term, true) || it.label.contains(term, true) || it.summary.contains(term, true)
                })
            }) { item ->
                WorkspaceRow(item.label, item.summary) {
                    onSelect(item.name)
                    onDismiss()
                }
            }
        }
    }
}

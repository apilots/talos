package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.MenuBook
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleStartEffect
import love.talos.sdk.*
import love.talos.ui.TalosColors

private val PluginKind.icon get() = when (this) {
    PluginKind.PLUGIN -> Icons.Default.Extension
    PluginKind.SKILL -> Icons.AutoMirrored.Filled.MenuBook
    PluginKind.MCP -> Icons.Default.Dns
}

private val PluginKind.label get() = when (this) {
    PluginKind.PLUGIN -> R.string.workspace_plugins
    PluginKind.SKILL -> R.string.workspace_skill
    PluginKind.MCP -> R.string.workspace_mcp
}

private val WorkspacePlugin.status get() = when (enabled) {
    true -> R.string.workspace_enabled
    false -> R.string.workspace_disabled
    null -> R.string.workspace_readonly
}

@Composable
internal fun WorkspacePlugins(gateway: Gateway, computer: String, state: WorkspaceActions) {
    var tab by remember { mutableIntStateOf(0) }
    var query by remember { mutableStateOf("") }
    var selected by remember { mutableStateOf<WorkspacePlugin?>(null) }
    LifecycleStartEffect(gateway) {
        onStopOrDispose { if (!state.busy) selected = null }
    }
    WorkspaceSearch(query, R.string.workspace_find_plugins) { query = it }
    WorkspaceTabs(PluginKind.entries.map { it.label }, tab, !state.busy) { tab = it }
    val kind = PluginKind.entries[tab]
    val term = query.trim()
    val heading = stringResource(if (kind == PluginKind.SKILL) R.string.workspace_local_skills else R.string.workspace_installed)
    WorkspaceList(state, kind, { item: WorkspacePlugin -> item.id },
        group = { heading }, emptyLabel = if (term.isBlank()) R.string.workspace_empty else R.string.workspace_no_matches,
        matches = { it.name.contains(term, true) || it.summary.contains(term, true) },
        onLoaded = { entries -> if (entries.none { it.id == selected?.id }) selected = null },
        load = {
            WorkspacePage(gateway.workspacePlugins(kind == PluginKind.SKILL).filter { it.kind == kind })
        }) { item ->
        WorkspaceRow(item.name, item.summary, kind.icon, stringResource(item.status)) { selected = item }
    }
    selected?.let { entry ->
        PluginDetail(gateway, computer, entry, state) { selected = null }
    }
}

@Composable
private fun PluginDetail(
    gateway: WorkspaceGateway, computer: String, entry: WorkspacePlugin, state: WorkspaceActions, dismiss: () -> Unit,
) = key(entry) {
    var current by remember { mutableStateOf<WorkspacePlugin?>(null) }
    var confirming by remember { mutableStateOf(false) }
    var loading by remember { mutableStateOf(true) }
    var error by remember { mutableIntStateOf(0) }
    var uncertain by remember { mutableStateOf(false) }
    var revision by remember { mutableIntStateOf(0) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(revision) {
        loading = true
        error = 0
        try {
            current = gateway.workspacePlugin(entry)
        } catch (failure: TalosException) {
            current = null
            error = workspaceFailure(failure)
        } finally {
            loading = false
        }
    }
    WorkspaceDetail(current?.name ?: entry.name, dismiss, state.busy) {
        if (loading || state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        if (uncertain) Text(stringResource(R.string.workspace_unconfirmed), color = TalosColors.gold)
        if (error != 0) TextButton({ revision++ }) {
            Text(stringResource(error) + " " + stringResource(R.string.chat_retry))
        }
        current?.let { item ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Icon(item.kind.icon, null, tint = if (item.kind == PluginKind.SKILL) TalosColors.gold else TalosColors.blue)
                Column {
                    Text(stringResource(item.kind.label), style = MaterialTheme.typography.titleMedium)
                    Text("$computer · " + stringResource(item.status), color = TalosColors.muted)
                }
            }
            SelectionContainer { Text(item.summary) }
            if (item.kind == PluginKind.PLUGIN && item.canToggle) {
                val title = stringResource(if (item.enabled == true) R.string.workspace_plugin_disable else R.string.workspace_plugin_enable)
                OutlinedButton({ confirming = true }, Modifier.fillMaxWidth(), enabled = !state.busy && !loading) { Text(title) }
                if (confirming) WorkspaceConfirm(title, "$computer · ${item.name}", { confirming = false }) {
                    confirming = false
                    state.run(scope) {
                        uncertain = false
                        try {
                            current = gateway.togglePlugin(item)
                        } catch (failure: TalosException) {
                            current = null
                            error = workspaceFailure(failure, mutation = true)
                            if (error != R.string.workspace_forbidden) {
                                // A lost acknowledgement is not a reason to repeat the mutation.
                                uncertain = true
                                revision++
                            }
                        }
                    }
                }
            }
            if (item.detail.isNotBlank() && item.detail != item.summary) SelectionContainer { Text(item.detail, color = TalosColors.dim) }
        }
    }
}

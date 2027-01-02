package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import love.talos.sdk.*
import love.talos.ui.TalosColors
import java.util.UUID

internal enum class TeamAction(val title: Int) {
    NEW(R.string.team_new), ADD(R.string.team_add), EDIT(R.string.team_edit), MOVE(R.string.team_move),
    HANDOFF(R.string.team_handoff), DELETE(R.string.team_delete),
}

internal data class TeamEdit(val action: TeamAction, val member: TeamMember? = null)

@Composable
private fun TeamOptions(title: String, choices: List<Pair<String, String>>, value: String?, select: (String) -> Unit) {
    var menu by remember { mutableStateOf(false) }
    Box {
        TextButton(onClick = { menu = true }) {
            Text(title + " · " + (choices.find { it.first == value }?.second ?: "…"), color = TalosColors.blue)
        }
        DropdownMenu(menu, onDismissRequest = { menu = false }) {
            choices.forEach { (key, label) ->
                DropdownMenuItem(text = { Text(label) }, onClick = { select(key); menu = false })
            }
        }
    }
}

@Composable
internal fun TeamEditor(
    gateway: Gateway, edit: TeamEdit, team: AgentTeam?, teams: List<AgentTeam>, roster: List<TeamMember>,
    computer: String, dismiss: () -> Unit, refresh: (String?) -> Unit,
) {
    val action = edit.action
    val member = edit.member
    val scope = rememberCoroutineScope()
    val id = remember { UUID.randomUUID().toString() }
    var draft by remember { mutableStateOf(TeamDraft(id, team?.teamId.orEmpty())) }
    var original by remember { mutableStateOf<TeamMember?>(null) }
    var target by remember { mutableStateOf<String?>(null) }
    var successor by remember { mutableStateOf<TeamMember?>(null) }
    var saving by remember { mutableStateOf(false) }
    var failed by remember { mutableStateOf(false) }
    val provider = draft.provider
    var retry by remember(provider) { mutableIntStateOf(0) }
    var loadFailed by remember(provider, retry) { mutableStateOf(false) }
    var loading by remember(provider, original, retry) { mutableStateOf(true) }
    var providers by remember { mutableStateOf(emptyList<String>()) }
    var catalog by remember(provider) { mutableStateOf<ProviderCatalog?>(null) }
    val configuring = action == TeamAction.EDIT || action == TeamAction.ADD
    val needsSuccessor = action == TeamAction.HANDOFF ||
        (action == TeamAction.MOVE && member?.leader == true && roster.size > 1)
    LaunchedEffect(provider, original, retry) {
        if (!configuring) return@LaunchedEffect
        try {
            if (action == TeamAction.ADD && providers.isEmpty()) {
                providers = gateway.providers()
                if (providers.isEmpty()) {
                    loadFailed = true
                    return@LaunchedEffect
                }
                if (draft.provider !in providers) {
                    draft = draft.copy(provider = providers.first())
                    return@LaunchedEffect
                }
            }
            if (action == TeamAction.EDIT && original == null) {
                val row = gateway.teamMember(checkNotNull(member).id)
                if (row.teamId != team?.teamId || row.agentRef != member.agentRef || row.providerKind != member.providerKind) failed = true
                else {
                    original = row
                    draft = TeamDraft(row.id, row.teamId, row.name, row.description, row.enabled, row.providerKind)
                }
                return@LaunchedEffect
            }
            val fresh = gateway.providerCatalog(provider, original?.id, refresh = retry > 0)
            ensureActive()
            if (draft.provider != provider) return@LaunchedEffect
            catalog = fresh
            draft.selection?.let { draft = draft.copy(selection = it.withFreshModels(fresh.models)) }
        } catch (_: TalosException) {
            loadFailed = true
        } finally {
            loading = false
        }
    }
    fun close() {
        if (!saving) {
            if (failed) refresh(null) else dismiss()
        }
    }
    WorkersSheet(stringResource(action.title), ::close) {
        Column(Modifier.fillMaxWidth().imePadding().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(listOfNotNull(computer, team?.name, member?.name).joinToString(" · "), color = TalosColors.dim)
            if (loadFailed) {
                TextButton(onClick = { retry++ }) { Text(stringResource(R.string.worker_retry)) }
            }
            if (failed) {
                TextButton(onClick = { refresh(null) }) { Text(stringResource(R.string.team_action_failed)) }
            } else if (saving || (configuring && loading)) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (!failed && !saving && (!configuring || catalog != null)) {
                val named = action in listOf(TeamAction.NEW, TeamAction.ADD, TeamAction.EDIT)
                if (named) OutlinedTextField(draft.name, { draft = draft.copy(name = it) },
                    Modifier.fillMaxWidth(), singleLine = true, label = { Text(stringResource(R.string.team_name)) })
                if (action == TeamAction.ADD || action == TeamAction.EDIT) {
                    OutlinedTextField(draft.description, { draft = draft.copy(description = it) },
                        Modifier.fillMaxWidth(), minLines = 2, label = { Text(stringResource(R.string.team_profile)) })
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(stringResource(R.string.team_enabled), Modifier.weight(1f))
                        Switch(draft.enabled, { draft = draft.copy(enabled = it) })
                    }
                    if (action == TeamAction.ADD) {
                        TeamOptions(stringResource(R.string.team_provider), providers.map { it to providerName(it) },
                            draft.provider) { if (draft.provider != it) draft = draft.copy(provider = it, selection = null) }
                    } else {
                        Text(stringResource(R.string.team_provider) + " · " + providerName(draft.provider))
                    }
                    if (draft.provider != "kernel") {
                        TextButton(enabled = !loading, onClick = { retry++ }) {
                            Text(stringResource(R.string.provider_refresh_models))
                        }
                    }
                    catalog?.let { models ->
                        val options = draft.selection ?: original?.metadata?.options(draft.provider, models)
                            ?: ProviderOptions(draft.provider)
                        ProviderModels(models, options.model, options.effort, creating = true, enabled = !loading && !loadFailed,
                            select = { draft = draft.copy(selection = ProviderOptions(draft.provider, it)) },
                            allowReset = true,
                            setEffort = { draft = draft.copy(selection = options.copy(effort = it)) })
                    }
                    TeamAvatarEditor(gateway, original?.metadata, draft) { draft = it }
                }
                if (action == TeamAction.DELETE) Text(stringResource(R.string.team_delete_warning), color = TalosColors.gold)
                if (action == TeamAction.MOVE) {
                    TeamOptions(stringResource(R.string.team_target), teams.filter { it.teamId != team?.teamId }
                        .map { it.teamId to it.name }, target) { target = it }
                }
                if (needsSuccessor) {
                    TeamOptions(stringResource(R.string.team_successor), roster.filter { it.id != member?.id }
                        .map { it.id to it.name }, successor?.id) { id -> successor = roster.find { it.id == id } }
                }
                val title = draft.name.trim()
                val limit = if (action == TeamAction.NEW) 80 else 256
                val valid = (!named || title.codePointCount(0, title.length) in 1..limit) &&
                    (!needsSuccessor || successor != null) && (action != TeamAction.MOVE || target != null)
                Button(enabled = valid && (!configuring || (!loading && !loadFailed)), onClick = {
                    if (!saving) {
                        saving = true
                        scope.launch {
                            try {
                                when (action) {
                                    TeamAction.NEW -> gateway.createTeam(id, title)
                                    TeamAction.ADD, TeamAction.EDIT -> gateway.saveMember(draft, original)
                                    TeamAction.DELETE -> gateway.deleteMember(checkNotNull(member))
                                    else -> gateway.transferMember(checkNotNull(member), target, successor)
                                }
                                refresh(if (action == TeamAction.NEW) id else null)
                            } catch (_: TalosException) {
                                failed = true
                            } finally {
                                saving = false
                            }
                        }
                    }
                }) { Text(stringResource(if (action == TeamAction.EDIT) R.string.team_save else action.title)) }
            }
        }
    }
}

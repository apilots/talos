package love.talos.sessions

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.ui.TalosColors

@Composable
internal fun TeamHeader(title: String, subtitle: String, back: () -> Unit, actions: @Composable RowScope.() -> Unit) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 6.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        IconButton(onClick = back) {
            Icon(Icons.AutoMirrored.Filled.KeyboardArrowLeft, stringResource(R.string.chat_back))
        }
        Column(Modifier.weight(1f)) {
            Text(title, fontSize = 19.sp, fontWeight = FontWeight.SemiBold)
            Text(subtitle, color = TalosColors.muted, fontSize = 13.sp)
        }
        actions()
    }
}

@Composable
fun TeamsScreen(gateway: Gateway, computer: String, onBack: () -> Unit, drafts: TeamDrafts) = key(gateway) {
    var teams by remember { mutableStateOf(emptyList<AgentTeam>()) }
    var members by remember { mutableStateOf(emptyList<TeamMember>()) }
    var current by remember { mutableStateOf<String?>(null) }
    var chat by remember { mutableStateOf<TeamMember?>(null) }
    var edit by remember { mutableStateOf<TeamEdit?>(null) }
    var revision by remember { mutableIntStateOf(0) }
    var loading by remember { mutableStateOf(true) }
    var failed by remember { mutableStateOf(false) }
    var query by remember(current) { mutableStateOf("") }
    val team = teams.find { it.teamId == current }
    val roster = members.filter { it.teamId == current }.sortedByDescending { it.leader }
    LaunchedEffect(revision) {
        loading = true
        failed = false
        try {
            coroutineScope {
                val rows = async { gateway.teamMembers() }
                val directory = gateway.teams()
                val visible = rows.await().filter { member ->
                    directory.any { it.teamId == member.teamId && it.nodeId == member.agentRef.nodeId }
                }
                ensureActive()
                teams = directory
                members = visible
                if (directory.none { it.teamId == current }) current = null
            }
        } catch (_: TalosException) {
            teams = emptyList()
            members = emptyList()
            failed = true
        } finally {
            if (isActive) loading = false
        }
    }
    fun back() {
        when {
            chat != null -> { chat = null; revision++ }
            current != null -> current = null
            else -> onBack()
        }
    }
    BackHandler { back() }
    Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        val member = chat
        if (member != null && team != null) {
            key(member.id) { TeamChat(gateway, member, roster, "${team.name} · $computer", ::back, drafts) { chat = it } }
        } else {
            TeamHeader(team?.name ?: stringResource(R.string.team_title), computer, ::back) {
                IconButton(onClick = { revision++ }, enabled = !loading) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.team_refresh))
                }
                IconButton(onClick = { edit = TeamEdit(if (team == null) TeamAction.NEW else TeamAction.ADD) },
                    enabled = !loading && !failed) {
                    Icon(Icons.Default.Add, stringResource(if (team == null) R.string.team_new else R.string.team_add))
                }
            }
            if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
            Column(Modifier.padding(horizontal = 18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (failed) TextButton(onClick = { revision++ }) { Text(stringResource(R.string.worker_retry)) }
                else {
                    OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth(), singleLine = true,
                        leadingIcon = { Icon(Icons.Default.Search, null) }, placeholder = { Text(stringResource(R.string.team_search)) })
                    fun matches(row: TeamMember) = listOf(row.name, row.providerKind, row.description).any { it.contains(query, true) }
                    if (team == null) {
                        val filtered = teams.filter { row -> row.name.contains(query, true) ||
                            members.any { it.teamId == row.teamId && matches(it) } }
                        if (!loading && filtered.isEmpty()) EmptyTeams(query, R.string.team_empty)
                        LazyColumn {
                            items(filtered, key = { it.teamId }) { row ->
                                val rows = members.filter { it.teamId == row.teamId }
                                ListItem(
                                    headlineContent = { Text(row.name, fontWeight = FontWeight.SemiBold) },
                                    supportingContent = {
                                        val lead = rows.find { it.leader }?.name
                                        Text(listOfNotNull(lead, stringResource(R.string.team_count, rows.size)).joinToString(" · "))
                                    },
                                    leadingContent = { Icon(Icons.Default.Groups, null, tint = TalosColors.blue) },
                                    trailingContent = { if (row.isDefault) Text(stringResource(R.string.team_default)) },
                                    modifier = Modifier.clickable(enabled = !loading) { current = row.teamId },
                                )
                                HorizontalDivider(color = TalosColors.line)
                            }
                        }
                    } else {
                        val filtered = roster.filter(::matches)
                        if (!loading && filtered.isEmpty()) EmptyTeams(query, R.string.team_empty_members)
                        LazyColumn {
                            items(filtered, key = { it.id }) { row ->
                                TeamMemberRow(gateway, row, roster.size, teams.size, !loading,
                                    { chat = row }, { edit = TeamEdit(it, row) })
                            }
                        }
                    }
                }
            }
        }
    }
    edit?.let { action ->
        TeamEditor(gateway, action, team, teams, roster, { edit = null }) { id ->
            edit = null
            if (id != null) current = id
            revision++
        }
    }
}

@Composable
private fun EmptyTeams(query: String, empty: Int) {
    Text(stringResource(if (query.isBlank()) empty else R.string.team_no_results), color = TalosColors.muted)
}

@Composable
private fun TeamMemberRow(
    gateway: Gateway, member: TeamMember, count: Int, teamCount: Int, enabled: Boolean,
    open: () -> Unit, edit: (TeamAction) -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    var preview by remember(member) { mutableStateOf("") }
    LaunchedEffect(member) {
        try {
            val id = member.conversationSessionId
            if (id != null && gateway.verifyPrimary(member, id)) {
                val state = gateway.snapshot(id)
                preview = state.messages.lastOrNull { !it.isUser && !it.isNotice && it.text.isNotBlank() }
                    ?.text?.take(200).orEmpty()
            }
            if (preview.isBlank()) {
                val profile = gateway.teamMember(member.id)
                if (profile.teamId == member.teamId && profile.definitionRevision == member.definitionRevision) {
                    preview = profile.description
                }
            }
        } catch (_: TalosException) {
            // A private or unavailable conversation must not hide its roster entry.
        }
    }
    ListItem(
        headlineContent = { Text(member.name, fontWeight = FontWeight.SemiBold) },
        leadingContent = {
            TeamAvatar(gateway, member.metadata)
        },
        supportingContent = {
            Text(listOfNotNull(if (member.leader) stringResource(R.string.team_leader) else null,
                providerName(member.providerKind), when {
                    !member.enabled -> stringResource(R.string.team_disabled)
                    !member.available -> stringResource(R.string.team_unavailable)
                    else -> null
                }).joinToString(" · "), color = TalosColors.muted)
            if (preview.isNotBlank()) Text(preview, maxLines = 2, color = TalosColors.dim)
        },
        trailingContent = {
            Box {
                IconButton(onClick = { menu = true }, enabled = enabled) {
                    Icon(Icons.Default.MoreHoriz, stringResource(R.string.team_manage))
                }
                DropdownMenu(menu, onDismissRequest = { menu = false }) {
                    val actions = buildList {
                        add(TeamAction.EDIT)
                        if (member.leader && count > 1) add(TeamAction.HANDOFF)
                        if (teamCount > 1) add(TeamAction.MOVE)
                        if (!member.system && (!member.leader || count == 1)) add(TeamAction.DELETE)
                    }
                    actions.forEach { action ->
                        DropdownMenuItem(text = { Text(stringResource(action.title)) },
                            onClick = { menu = false; edit(action) })
                    }
                }
            }
        },
        modifier = Modifier.clickable(enabled = enabled, onClick = open),
    )
    HorizontalDivider(color = TalosColors.line)
}

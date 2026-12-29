package love.talos.sessions

import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.ui.TalosColors
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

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
    val chats = remember { mutableStateListOf<TeamChatRoute>() }
    val chatState = rememberSaveableStateHolder()
    val directoryState = rememberLazyListState()
    val rosterState = remember(current) { LazyListState() }
    var edit by remember { mutableStateOf<TeamEdit?>(null) }
    var revision by remember { mutableIntStateOf(0) }
    var loading by remember { mutableStateOf(true) }
    var failed by remember { mutableStateOf(false) }
    var directoryQuery by remember { mutableStateOf("") }
    var rosterQuery by remember(current) { mutableStateOf("") }
    val team = teams.find { it.teamId == current }
    val query = if (team == null) directoryQuery else rosterQuery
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
            chats.isNotEmpty() -> {
                chatState.removeState(chats.size)
                chats.removeAt(chats.lastIndex)
                if (chats.isEmpty()) revision++
            }
            current != null -> current = null
            else -> onBack()
        }
    }
    BackHandler { back() }
    Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        val route = chats.lastOrNull()
        if (route != null && team != null) {
            chatState.SaveableStateProvider(chats.size) {
                TeamChat(gateway, route, roster, "${team.name} · $computer", ::back, drafts) {
                    chats.add(TeamChatRoute(it))
                }
            }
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
                    OutlinedTextField(query, { if (team == null) directoryQuery = it else rosterQuery = it }, Modifier.fillMaxWidth(), singleLine = true,
                        leadingIcon = { Icon(Icons.Default.Search, null) }, placeholder = { Text(stringResource(R.string.team_search)) })
                    fun matches(row: TeamMember) = listOf(row.name, row.providerKind, row.description).any { it.contains(query, true) }
                    if (team == null) {
                        val filtered = teams.filter { row -> row.name.contains(query, true) ||
                            members.any { it.teamId == row.teamId && matches(it) } }
                        if (!loading && filtered.isEmpty()) EmptyTeams(query, R.string.team_empty)
                        LazyColumn(state = directoryState) {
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
                        LazyColumn(state = rosterState) {
                            for ((leader, group) in filtered.groupBy { it.leader }) {
                                item {
                                    Text(stringResource(if (leader) R.string.team_leader else R.string.team_members),
                                        Modifier.padding(top = 12.dp).semantics { heading() }, color = TalosColors.muted)
                                }
                                items(group, key = { it.id }) { row ->
                                    TeamMemberRow(gateway, row, roster.size, teams.size, !loading, revision,
                                        { chats.add(TeamChatRoute(row)) }, { edit = TeamEdit(it, row) })
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    edit?.let { action ->
        TeamEditor(gateway, action, team, teams, roster, computer, { edit = null }) { id ->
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
private fun MemberActivityTime(epochSeconds: Long, modifier: Modifier) {
    val locale = LocalConfiguration.current.locales[0]
    val date = Instant.ofEpochSecond(epochSeconds).atZone(ZoneId.systemDefault())
    val formatter = if (date.toLocalDate() == LocalDate.now()) {
        DateTimeFormatter.ofLocalizedTime(FormatStyle.SHORT).withLocale(locale)
    } else {
        DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(locale, "Md"), locale)
    }
    val full = date.format(DateTimeFormatter.ofLocalizedDateTime(FormatStyle.LONG, FormatStyle.SHORT).withLocale(locale))
    Text(date.format(formatter), modifier.semantics { contentDescription = full },
        fontSize = 12.sp, color = TalosColors.muted, maxLines = 1)
}

@Composable
private fun TeamMemberRow(
    gateway: Gateway, member: TeamMember, count: Int, teamCount: Int, enabled: Boolean, revision: Int,
    open: () -> Unit, edit: (TeamAction) -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    var preview by remember(member) { mutableStateOf("") }
    var waiting by remember(member) { mutableStateOf(false) }
    LaunchedEffect(member, revision) {
        waiting = false
        preview = ""
        try {
            val id = member.conversationSessionId
            if (id != null && gateway.verifyPrimary(member, id)) {
                val state = gateway.snapshot(id)
                waiting = state.waitingForInput || state.pendingAction != null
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
    val status = when {
        waiting -> stringResource(R.string.team_waiting)
        !member.enabled -> stringResource(R.string.team_disabled)
        !member.available -> stringResource(R.string.team_unavailable)
        else -> null
    }
    ListItem(
        headlineContent = {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(member.name, Modifier.weight(1f, fill = false).alignByBaseline(),
                    fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (status == null) member.activity?.let {
                    MemberActivityTime(it.lastActivityAt, Modifier.alignByBaseline())
                }
            }
        },
        leadingContent = {
            TeamAvatar(gateway, member.metadata)
        },
        supportingContent = {
            Column {
                Text(listOfNotNull(providerName(member.providerKind), status).joinToString(" · "),
                    color = if (waiting) TalosColors.gold else TalosColors.muted)
                if (preview.isNotBlank()) Text(preview, maxLines = 2, color = TalosColors.dim)
            }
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

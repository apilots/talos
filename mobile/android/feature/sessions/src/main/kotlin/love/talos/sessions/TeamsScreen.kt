package love.talos.sessions

import android.text.format.DateFormat
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import love.talos.ui.TalosHeader
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.*
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import love.talos.sdk.*
import love.talos.ui.TalosColors
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

data class TeamAccess(val gateway: Gateway, val drafts: TeamDrafts)

data class TeamSource(
    val id: String, val name: String, val access: TeamAccess?,
    val online: Boolean = true, val failed: Boolean = false, val retry: () -> Unit = {},
)

/** IDs are scoped to the source. Losing the source also invalidates its selection and drafts. */
private class TeamDirectory(val id: String, val access: TeamAccess) {
    val gateway get() = access.gateway
    var teams by mutableStateOf(emptyList<AgentTeam>())
    var members by mutableStateOf(emptyList<TeamMember>())
    var loading by mutableStateOf(true)
    var failed by mutableStateOf(false)
    var revision by mutableIntStateOf(0)
    val previews = mutableStateMapOf<TeamRef, MemberPreview>()
    private val reads = Semaphore(4)

    fun refresh() {
        loading = true
        failed = false
        previews.clear()
        revision++
    }

    suspend fun load() {
        try {
            coroutineScope {
                val rows = async { gateway.teamMembers() }
                val directory = gateway.teams().filter { it.nodeId == id }
                val teamIds = directory.mapTo(mutableSetOf()) { it.teamId }
                val visible = rows.await().filter { it.agentRef.nodeId == id && it.teamId in teamIds }
                ensureActive()
                teams = directory
                members = visible
            }
        } catch (_: TalosException) {
            currentCoroutineContext().ensureActive()
            teams = emptyList()
            members = emptyList()
            failed = true
        } finally {
            if (currentCoroutineContext().isActive) loading = false
        }
    }

    @Composable
    fun LoadPreview(member: TeamMember, includeProfile: Boolean) {
        val owner = LocalLifecycleOwner.current
        LaunchedEffect(this, member, revision, includeProfile, loading, owner) {
            if (loading) return@LaunchedEffect
            owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                do {
                    val preview = reads.withPermit {
                        gateway.memberPreview(member, includeProfile, previews[member.agentRef])
                    }
                    ensureActive()
                    previews[member.agentRef] = preview
                    delay(member.previewDelayMillis(preview.status) ?: break)
                } while (isActive)
            }
        }
    }

    fun matches(row: TeamMember, term: String) = row.name.contains(term, true) || row.providerKind.contains(term, true) ||
        (previews[row.agentRef]?.description ?: row.description).contains(term, true)
}

private fun androidx.compose.foundation.lazy.LazyListScope.directoryRows(
    directory: TeamDirectory, query: String, open: (String) -> Unit, chat: (TeamMember) -> Unit,
) = with(directory) {
    val term = query.trim()
    val groups = members.groupBy { it.teamId }
    val filtered = teams.filter { row -> row.name.contains(term, true) ||
        groups[row.teamId].orEmpty().any { matches(it, term) } }
    if (!loading && filtered.isEmpty()) item { EmptyTeams(query, R.string.team_empty) }
    val prefix = "${id.length}:$id:"
    for (row in filtered) {
        val rows = groups[row.teamId].orEmpty().sortedByDescending { it.leader }
        item(key = "${prefix}team:${row.teamId}") {
            for (member in rows) if (member.conversationSessionId != null && (term.isEmpty() || !matches(member, term))) {
                key(member.agentRef) { LoadPreview(member, false) }
            }
            TeamSummary(gateway, row, rows, previews, !loading) {
                open(row.teamId)
            }
        }
        if (term.isNotEmpty()) items(rows.filter { matches(it, term) }, key = { "${prefix}member:${it.id}" }) { member ->
            LoadPreview(member, true)
            TeamMemberRow(gateway, member, rows.size, teams.size, !loading, previews[member.agentRef], { chat(member) }, null)
        }
    }
}

private data class TeamSelection(val directory: TeamDirectory, val teamId: String? = null, val member: TeamMember? = null)

@Composable
fun TeamsScreen(
    sources: List<TeamSource>, combined: Boolean, query: String, onBack: () -> Unit,
    directoryShell: @Composable (@Composable () -> Unit) -> Unit,
) {
    AvatarHostScope { TeamsContent(sources, combined, query, onBack, directoryShell) }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TeamsContent(
    sources: List<TeamSource>, combined: Boolean, query: String, onBack: () -> Unit,
    directoryShell: @Composable (@Composable () -> Unit) -> Unit,
) {
    val directories = sources.associate { source ->
        val access = source.access
        source.id to key(source.id, access) {
            if (!source.online || access == null) null else {
                val directory = remember { TeamDirectory(source.id, access) }
                LaunchedEffect(directory.revision) { directory.load() }
                directory
            }
        }
    }
    var selected by remember { mutableStateOf<TeamSelection?>(null) }
    val active = selected?.directory?.takeIf { directories[it.id] === it }
    if (active == null && selected != null) SideEffect { selected = null }
    val directoryState = rememberLazyListState()
    key(active) {
        val current = selected?.teamId
        val chats = remember { mutableStateListOf<TeamChatRoute>().apply {
            selected?.member?.let { add(TeamChatRoute(it)) }
        } }
        val chatState = rememberSaveableStateHolder()
        val rosterState = rememberLazyListState()
        var edit by remember { mutableStateOf<TeamEdit?>(null) }
        val creating = active != null && current == null && chats.isEmpty()
        val shownTeam = chats.lastOrNull()?.member?.teamId ?: current
        val team = active?.teams?.find { it.teamId == shownTeam }
        val roster = active?.members.orEmpty().filter { it.teamId == shownTeam }.sortedByDescending { it.leader }
        val computer = sources.firstOrNull { it.id == active?.id }?.name.orEmpty()
        fun back() {
            when {
                chats.isNotEmpty() -> {
                    chatState.removeState(chats.size)
                    chats.removeAt(chats.lastIndex)
                    if (chats.isEmpty()) {
                        active?.refresh()
                        if (current == null) selected = null
                    }
                }
                active != null -> selected = null
                else -> onBack()
            }
        }
        BackHandler { back() }
        if (active == null || creating) {
            directoryShell {
                PullToRefreshBox(false, { directories.values.filterNotNull().filterNot { it.loading }.forEach { it.refresh() } },
                    Modifier.fillMaxSize()) {
                    LazyColumn(Modifier.fillMaxSize(), state = directoryState,
                        contentPadding = PaddingValues(start = 21.dp, end = 21.dp, bottom = 18.dp)) {
                        for (source in sources) {
                            val directory = directories[source.id]
                            item(key = "host:${source.id}") {
                                if (combined) Row(Modifier.fillMaxWidth().padding(vertical = 10.dp).semantics { heading() },
                                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    Icon(Icons.Default.LaptopMac, null, Modifier.size(18.dp), tint = TalosColors.muted)
                                    Text(source.name, Modifier.weight(1f), fontWeight = FontWeight.SemiBold, color = TalosColors.muted)
                                    if (!source.online) Text(stringResource(R.string.pref_offline), color = TalosColors.muted)
                                }
                                if (directory != null) {
                                    TeamDirectoryHeading(!directory.loading && !directory.failed) {
                                        selected = TeamSelection(directory)
                                    }
                                }
                                when {
                                    !source.online -> Unit
                                    directory?.failed == true || (directory == null && source.failed) ->
                                        TextButton({ if (directory != null) directory.refresh() else source.retry() }) {
                                            Text(stringResource(R.string.worker_retry))
                                        }
                                    directory == null || directory.loading -> LinearProgressIndicator(Modifier.fillMaxWidth())
                                }
                            }
                            if (directory != null && !directory.failed) directoryRows(directory, query,
                                { selected = TeamSelection(directory, teamId = it) },
                                { selected = TeamSelection(directory, member = it) })
                        }
                    }
                }
            }
        } else {
            Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
                val route = chats.lastOrNull()
                if (route != null && team != null) {
                    chatState.SaveableStateProvider(chats.size) {
                        TeamChat(active.gateway, route, roster, "${team.name} · $computer", ::back, active.access.drafts) {
                            chats.add(TeamChatRoute(it))
                        }
                    }
                } else if (team != null) {
                    TalosHeader(team.name, stringResource(R.string.chat_back), ::back, computer) {
                        IconButton({ edit = TeamEdit(TeamAction.ADD) }, enabled = !active.loading && !active.failed) {
                            Icon(Icons.Default.Add, stringResource(R.string.team_add),
                                Modifier.size(44.dp).background(TalosColors.light, CircleShape).padding(10.dp))
                        }
                    }
                    if (active.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
                    PullToRefreshBox(false, { if (!active.loading) active.refresh() }, Modifier.fillMaxSize()) {
                        Column(Modifier.fillMaxSize().padding(horizontal = 21.dp)) {
                            var search by remember(team.teamId) { mutableStateOf("") }
                            if (roster.size > 8 || search.isNotEmpty()) WorkspaceSearch(search, R.string.team_search) { search = it }
                            val filtered = roster.filter { active.matches(it, search.trim()) }
                            if (!active.loading && filtered.isEmpty()) EmptyTeams(search, R.string.team_empty_members)
                            LazyColumn(state = rosterState) {
                                for ((leader, group) in filtered.groupBy { it.leader }) {
                                    item {
                                        Text(stringResource(if (leader) R.string.team_leader else R.string.team_members),
                                            Modifier.padding(top = 12.dp).semantics { heading() }, color = TalosColors.muted)
                                    }
                                    items(group, key = { it.id }) { row ->
                                        active.LoadPreview(row, true)
                                        TeamMemberRow(active.gateway, row, roster.size, active.teams.size, !active.loading, active.previews[row.agentRef],
                                            { chats.add(TeamChatRoute(row)) }, { edit = TeamEdit(it, row) })
                                    }
                                }
                            }
                        }
                    }
                } else if (active.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
                else if (shownTeam != null) LaunchedEffect(shownTeam) { selected = null }
            }
        }
        val action = if (creating) TeamEdit(TeamAction.NEW) else edit
        if (active != null && action != null) {
            key(active.gateway, team?.teamId, action.action, action.member?.id) {
                TeamEditor(active.gateway, action, team, active.teams, roster, computer, {
                    edit = null
                    if (creating) selected = null
                }) { id ->
                    edit = null
                    if (creating) selected = id?.let { TeamSelection(active, teamId = it) }
                    active.refresh()
                }
            }
        }
    }
}

@Composable
private fun TeamDirectoryHeading(enabled: Boolean, create: () -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(stringResource(R.string.team_mine), Modifier.weight(1f).semantics { heading() },
            color = TalosColors.muted, fontSize = 15.sp, fontWeight = FontWeight.Medium)
        TextButton(onClick = create, enabled = enabled) {
            Icon(Icons.Default.Add, null, Modifier.size(18.dp))
            Spacer(Modifier.width(4.dp))
            Text(stringResource(R.string.team_new))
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
    gateway: Gateway, member: TeamMember, count: Int, teamCount: Int, enabled: Boolean, summary: MemberPreview?,
    open: () -> Unit, edit: ((TeamAction) -> Unit)?,
) {
    var menu by remember { mutableStateOf(false) }
    val activity = member.avatarStatus(summary?.status ?: AgentStatus.IDLE)
    val waiting = activity == AgentStatus.WAITING
    val preview = summary?.reply?.takeIf { it.isNotBlank() }
        ?: (summary?.description ?: member.description).ifBlank { stringResource(R.string.team_no_messages) }
    val status = when {
        waiting -> stringResource(R.string.team_waiting)
        !member.enabled -> stringResource(R.string.team_disabled)
        !member.available -> stringResource(R.string.team_unavailable)
        activity != AgentStatus.IDLE -> stringResource(activity.label)
        else -> null
    }
    val stacked = LocalConfiguration.current.let { it.screenWidthDp / it.fontScale < 340 }
    @Composable fun Status() {
        if (status != null) Text(status, fontSize = 13.sp, color = if (waiting) TalosColors.gold else TalosColors.muted)
        else member.activity?.let { MemberActivityTime(it.lastActivityAt, Modifier) }
    }
    Row(Modifier.fillMaxWidth().heightIn(min = 74.dp), verticalAlignment = Alignment.CenterVertically) {
        Row(Modifier.weight(1f).clickable(enabled = enabled, onClick = open).padding(vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            TeamAvatar(gateway, member.metadata, 48.dp, activity, interactive = enabled)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Row(Modifier.heightIn(min = 24.dp), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(member.name, Modifier.weight(1f), fontSize = 17.sp, fontWeight = FontWeight.Medium,
                        maxLines = if (stacked) Int.MAX_VALUE else 1, overflow = TextOverflow.Ellipsis)
                    if (!stacked) Status()
                }
                if (stacked) Status()
                Text(preview, maxLines = if (stacked) Int.MAX_VALUE else 1, fontSize = 13.sp,
                    overflow = TextOverflow.Ellipsis, color = TalosColors.muted)
            }
        }
        if (edit != null) Box {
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
    }
}

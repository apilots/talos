package love.talos.home

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.outlined.EditNote
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import love.talos.ui.stringResource
import love.talos.ui.TalosHeader
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.SessionSummary
import love.talos.ui.TalosColors

/** Scoped to this account and Computer, never saved to the Android state bundle. */
internal class ProjectSearch {
    var search by mutableStateOf("")
    var submission by mutableIntStateOf(0)
}

class HomeBrowseState {
    internal var projectSearch = ProjectSearch()
    internal var filter by mutableStateOf(HomeFilter.RECENT)
    internal var search by mutableStateOf<String?>(null)
    internal var pinnedOpen by mutableStateOf(true)
    internal var projectsOpen by mutableStateOf(true)
    internal var recentOpen by mutableStateOf(true)
    internal var submission by mutableIntStateOf(0)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HomeScreen(
    username: String,
    computer: String,
    sessions: List<SessionSummary>,
    loading: Boolean,
    failed: Boolean,
    hasMore: Boolean,
    onComputers: () -> Unit,
    onLogout: () -> Unit,
    onRefresh: () -> Unit,
    onMore: () -> Unit,
    onOpen: (SessionSummary) -> Unit,
    onNew: () -> Unit,
    projects: ProjectState,
    actions: ProjectActions,
    onPreview: ((String?, SessionSummary) -> Unit)? = null,
    profile: (() -> Unit)? = null,
    teams: (() -> Unit)? = null,
    workspace: (() -> Unit)? = null,
    sources: List<HomeSource>? = null,
    computerId: String = "",
    containsMessage: (suspend (String, String) -> Boolean)? = null,
    connection: () -> Unit = onComputers,
    browse: HomeBrowseState = remember(username, computerId, computer) { HomeBrowseState() },
) {
    if (projects.catalog || projects.opened != null) {
        BackHandler { actions.leaveProject() }
        if (projects.searching) {
            val search = browse.projectSearch
            val query = search.search.trim()
            val result = HomeSource(computerId, computer, sessions, projects, loading, failed, hasMore,
                onRefresh, onMore, onOpen, containsMessage = containsMessage)
                .searchHistory(query, HomeFilter.RECENT, search.submission)
            Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding().imePadding()) {
                TalosHeader(stringResource(R.string.project_search_all), stringResource(R.string.project_back), actions::leaveProject)
                SearchField(search.search, { search.submission++ }) { search.search = it; search.submission = 0 }
                key(query) {
                    RecentChats(result.matches(query, HomeFilter.RECENT), result.loading, result.failed, hasMore,
                        query.isNotEmpty(), onRefresh, onMore, onOpen, projects, onPreview = onPreview)
                }
            }
            return
        }
        ProjectScreen(computer, projects, actions, onRefresh, onNew, {
            browse.projectSearch = ProjectSearch()
            actions.searchAllChats()
        }, connection) {
            RecentChats(sessions, loading, failed, hasMore, false, onRefresh, onMore, onOpen, projects, onPreview = onPreview)
        }
        return
    }
    val filter = browse.filter
    var account by remember(username) { mutableStateOf(false) }
    val search = browse.search
    fun updateSearch(text: String?) {
        browse.search = text
        browse.submission = 0
    }
    BackHandler(enabled = search != null && !account) { updateSearch(null) }
    Box(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        Column {
            HomeHeader(
                filter = filter, onFilter = { browse.filter = it },
                username = username,
                computer = computer,
                loading = loading,
                failed = failed,
                searching = search != null,
                onAccount = profile ?: { account = true },
                onComputers = onComputers,
                onSearch = { updateSearch(if (search == null) "" else null) },
            )
            val submission = browse.submission
            if (search != null) SearchField(search, { browse.submission++ }, onQuery = ::updateSearch)
            val query = search.orEmpty().trim()
            val local = HomeSource(computerId, computer, sessions, projects, loading, failed, hasMore, onRefresh,
                onMore, onOpen, containsMessage = containsMessage)
            val result = if (sources == null) local.searchHistory(query, filter, submission) else local
            val matches = result.matches(query, filter)
            val combined = sources?.map { source ->
                key(source.id) { source.searchHistory(query, filter, submission) }
            }
            PullToRefreshBox(isRefreshing = false, onRefresh = onRefresh, modifier = Modifier.weight(1f)) {
                key(username, computer, query, filter, submission) {
                    RecentChats(matches, result.loading, result.failed, hasMore, query.isNotEmpty() || filter != HomeFilter.RECENT,
                        onRefresh, onMore, onOpen, projects,
                        if (search == null && filter == HomeFilter.RECENT && sources == null) HomeSections(browse, actions) else null,
                        combined, if (sources == null) "" else query, filter, onPreview, clearFilter = { browse.filter = HomeFilter.RECENT })
                }
            }
        }
        if (search == null && teams != null && workspace != null) {
            HomeDock(false, home = {
                browse.filter = HomeFilter.RECENT
                browse.submission++
                onRefresh()
            }, teams, workspace)
        }
        FloatingActionButton(
            onClick = onNew,
            modifier = Modifier.align(Alignment.BottomEnd).padding(end = 22.dp, bottom = 12.dp).size(54.dp),
            shape = CircleShape,
            containerColor = TalosColors.ink,
            contentColor = TalosColors.base,
        ) {
            Icon(Icons.Outlined.EditNote, stringResource(R.string.home_new), Modifier.size(28.dp))
        }
    }
    if (account) {
        AlertDialog(
            onDismissRequest = { account = false },
            title = { Text(stringResource(R.string.home_account)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(username, fontWeight = FontWeight.SemiBold)
                    Text(stringResource(R.string.home_logout_detail))
                }
            },
            confirmButton = {
                TextButton(onClick = { account = false; onLogout() }) {
                    Text(stringResource(R.string.home_logout), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { account = false }) { Text(stringResource(R.string.home_cancel)) }
            },
        )
    }
}

@Composable
private fun HomeHeader(
    filter: HomeFilter,
    onFilter: (HomeFilter) -> Unit,
    username: String,
    computer: String,
    loading: Boolean,
    failed: Boolean,
    searching: Boolean,
    onAccount: () -> Unit,
    onComputers: () -> Unit,
    onSearch: () -> Unit,
    teamSearch: String? = null,
) {
    val account = stringResource(R.string.home_account)
    val switch = stringResource(R.string.home_switch, computer)
    Row(
        Modifier.fillMaxWidth().padding(start = 15.dp, end = 18.dp, top = 7.dp, bottom = 15.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(onClick = onAccount, modifier = Modifier.semantics { contentDescription = account }) {
            love.talos.ui.AccountAvatar(username)
        }
        Box(Modifier.weight(1f)) {
            Surface(
                onClick = onComputers,
                modifier = Modifier.semantics { contentDescription = switch },
                shape = CircleShape,
                color = TalosColors.light,
                contentColor = TalosColors.ink,
            ) {
                Row(
                    Modifier.heightIn(min = 38.dp).padding(horizontal = 12.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val narrow = LocalConfiguration.current.screenWidthDp / LocalDensity.current.fontScale < 350
                    if (!narrow) Box {
                        Icon(Icons.Default.LaptopMac, null, Modifier.size(19.dp))
                        if (!failed && !loading) {
                            Spacer(Modifier.align(Alignment.TopEnd).size(7.dp).background(TalosColors.green, CircleShape))
                        }
                    }
                    Text(computer, Modifier.weight(1f, fill = false), maxLines = if (narrow) 2 else 1, overflow = TextOverflow.Ellipsis,
                        fontSize = 15.sp, fontWeight = FontWeight.Medium)
                    Icon(Icons.Default.KeyboardArrowDown, null, Modifier.size(16.dp), tint = TalosColors.muted)
                }
            }
        }
        Box(contentAlignment = Alignment.Center) {
            Spacer(Modifier.size(if (teamSearch == null) 96.dp else 48.dp, 38.dp).background(TalosColors.light, CircleShape))
            Row {
                if (teamSearch == null) FilterMenu(filter, onFilter)
                IconButton(onClick = onSearch) {
                    if (searching) Icon(Icons.Default.Close, stringResource(R.string.home_close))
                    else Icon(Icons.Default.Search, teamSearch ?: stringResource(R.string.home_search))
                }
            }
        }
    }
}

@Composable
private fun SearchField(query: String, submit: () -> Unit, hint: String = stringResource(R.string.home_hint), onQuery: (String) -> Unit) {
    val focus = remember { FocusRequester() }
    val manager = LocalFocusManager.current
    Row(
        Modifier.padding(horizontal = 20.dp).background(TalosColors.light, CircleShape)
            .heightIn(min = 48.dp).padding(horizontal = 14.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(Icons.Default.Search, null, tint = TalosColors.muted)
        BasicTextField(
            value = query,
            onValueChange = onQuery,
            modifier = Modifier.weight(1f).focusRequester(focus).semantics { contentDescription = hint },
            singleLine = true,
            textStyle = TextStyle(color = TalosColors.ink, fontSize = 16.sp),
            cursorBrush = SolidColor(TalosColors.blue),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
            keyboardActions = KeyboardActions(onSearch = { manager.clearFocus(); submit() }),
            decorationBox = { field ->
                Box {
                    if (query.isEmpty()) Text(hint, color = TalosColors.muted, fontSize = 16.sp)
                    field()
                }
            },
        )
        if (query.isNotEmpty()) IconButton({ onQuery(""); focus.requestFocus() }, Modifier.size(36.dp)) {
            Icon(Icons.Default.Cancel, stringResource(R.string.home_clear_search), tint = TalosColors.muted, modifier = Modifier.size(19.dp))
        }
    }
    LaunchedEffect(Unit) { if (query.isEmpty()) focus.requestFocus() }
}

@Composable
private fun BoxScope.HomeDock(
    agents: Boolean, home: () -> Unit, teams: () -> Unit, workspace: () -> Unit,
) {
    Surface(Modifier.align(Alignment.BottomStart).padding(start = 20.dp, bottom = 12.dp),
        color = TalosColors.panel, shape = CircleShape, shadowElevation = 2.dp) {
        Row(Modifier.padding(4.dp), verticalAlignment = Alignment.CenterVertically) {
            @Composable fun tab(active: Boolean) = Modifier.semantics { selected = active }
                .then(if (active) Modifier.background(TalosColors.light, CircleShape) else Modifier)
            IconButton(onClick = home, modifier = tab(!agents)) {
                Icon(Icons.Default.Home, stringResource(R.string.nav_home), tint = if (agents) TalosColors.dim else TalosColors.ink)
            }
            IconButton(onClick = teams, modifier = tab(agents)) {
                Icon(Icons.Default.PeopleOutline, stringResource(R.string.nav_teams), tint = if (agents) TalosColors.ink else TalosColors.dim)
            }
            IconButton(onClick = workspace) {
                Icon(Icons.Default.GridView, stringResource(R.string.nav_workspace), tint = TalosColors.dim)
            }
        }
    }
}

@Composable
fun TeamDirectoryFrame(
    username: String, computer: String, hint: String, query: String?, change: (String?) -> Unit,
    profile: () -> Unit, computers: () -> Unit, home: () -> Unit, workspace: () -> Unit,
    content: @Composable () -> Unit,
) {
    BackHandler(enabled = query != null) { change(null) }
    Box(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        Column(Modifier.fillMaxSize().padding(bottom = if (query == null) 78.dp else 0.dp)) {
            HomeHeader(HomeFilter.RECENT, {}, username, computer, false, false, query != null,
                profile, computers, { change(if (query == null) "" else null) }, hint)
            if (query != null) SearchField(query, {}, hint) { change(it) }
            content()
        }
        if (query == null) HomeDock(true, home, {}, workspace)
    }
}

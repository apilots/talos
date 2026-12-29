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
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.SessionSummary
import love.talos.ui.TalosColors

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
) {
    if (projects.catalog || projects.opened != null) {
        BackHandler { actions.leaveProject() }
        ProjectScreen(computer, projects, actions, onRefresh, onNew) {
            RecentChats(sessions, loading, failed, hasMore, false, onRefresh, onMore, onOpen, projects)
        }
        return
    }
    var account by remember(username) { mutableStateOf(false) }
    var search by remember(username, computer) { mutableStateOf<String?>(null) }
    BackHandler(enabled = search != null && !account) { search = null }
    Box(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        Column {
            HomeHeader(
                username = username,
                computer = computer,
                loading = loading,
                failed = failed,
                searching = search != null,
                onAccount = { account = true },
                onComputers = onComputers,
                onRefresh = onRefresh,
                onSearch = { search = if (search == null) "" else null },
            )
            if (search != null) SearchField(search.orEmpty()) { search = it }
            val query = search.orEmpty().trim()
            val matches = remember(sessions, query) {
                if (query.isEmpty()) sessions else sessions.filter { it.title.contains(query, ignoreCase = true) }
            }
            key(username, computer, query) {
                RecentChats(matches, loading, failed, hasMore, query.isNotEmpty(), onRefresh, onMore, onOpen,
                    projects, actions.takeIf { search == null })
            }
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
    username: String,
    computer: String,
    loading: Boolean,
    failed: Boolean,
    searching: Boolean,
    onAccount: () -> Unit,
    onComputers: () -> Unit,
    onRefresh: () -> Unit,
    onSearch: () -> Unit,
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
                    Box {
                        Icon(Icons.Default.LaptopMac, null, Modifier.size(19.dp))
                        if (!failed && !loading) {
                            Spacer(Modifier.align(Alignment.TopEnd).size(7.dp).background(TalosColors.green, CircleShape))
                        }
                    }
                    Text(computer, Modifier.weight(1f, fill = false), maxLines = 1, overflow = TextOverflow.Ellipsis,
                        fontSize = 15.sp, fontWeight = FontWeight.Medium)
                    Icon(Icons.Default.KeyboardArrowDown, null, Modifier.size(16.dp), tint = TalosColors.muted)
                }
            }
        }
        Box(contentAlignment = Alignment.Center) {
            Spacer(Modifier.size(96.dp, 38.dp).background(TalosColors.light, CircleShape))
            Row {
                IconButton(onClick = onRefresh, enabled = !loading) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.home_refresh))
                }
                IconButton(onClick = onSearch) {
                    if (searching) Icon(Icons.Default.Close, stringResource(R.string.home_close))
                    else Icon(Icons.Default.Search, stringResource(R.string.home_search))
                }
            }
        }
    }
}

@Composable
private fun SearchField(query: String, onQuery: (String) -> Unit) {
    val focus = remember { FocusRequester() }
    val manager = LocalFocusManager.current
    val hint = stringResource(R.string.home_hint)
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
            modifier = Modifier.fillMaxWidth().focusRequester(focus).semantics { contentDescription = hint },
            singleLine = true,
            textStyle = TextStyle(color = TalosColors.ink, fontSize = 16.sp),
            cursorBrush = SolidColor(TalosColors.blue),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
            keyboardActions = KeyboardActions(onSearch = { manager.clearFocus() }),
            decorationBox = { field ->
                Box {
                    if (query.isEmpty()) Text(hint, color = TalosColors.muted, fontSize = 16.sp)
                    field()
                }
            },
        )
    }
    LaunchedEffect(Unit) { focus.requestFocus() }
}

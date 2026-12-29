package love.talos.sessions

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import love.talos.ui.stringResource
import love.talos.ui.TalosHeader
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import love.talos.sdk.*
import love.talos.ui.ProviderIcon
import love.talos.ui.TalosColors

private enum class Page(val title: Int) {
    Profile(R.string.pref_profile), Settings(R.string.pref_settings), Usage(R.string.pref_usage),
    Connection(R.string.pref_service), Instructions(R.string.pref_instructions), Policy(R.string.pref_policy),
    Theme(R.string.pref_appearance), Locale(R.string.pref_language),
}

private val TalosException.accessDenied get() =
    reason == TalosException.Reason.FORBIDDEN || reason == TalosException.Reason.UNAUTHORIZED

internal class PreferenceRead<T> {
    var data by mutableStateOf<T?>(null)
    var error by mutableStateOf<Int?>(null)

    suspend fun load(block: suspend () -> T) {
        data = null
        error = null
        try {
            val result = block()
            currentCoroutineContext().ensureActive()
            data = result
        } catch (failure: TalosException) {
            currentCoroutineContext().ensureActive()
            error = if (failure.accessDenied) R.string.pref_denied else R.string.pref_failed
        }
    }

    @Composable
    fun Render(content: @Composable (T) -> Unit) {
        val issue = error
        val value = data
        when {
            issue != null -> Text(stringResource(issue), color = TalosColors.gold)
            value != null -> content(value)
            else -> CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
        }
    }
}

@Composable
fun PreferencesScreen(
    gateway: Gateway, computer: String, username: String, onSwitch: () -> Unit, onLogout: () -> Unit,
    onBack: () -> Unit, openSettings: Boolean = false, openConnection: Boolean = false,
) = key(gateway) {
    val initial = when {
        openConnection -> Page.Connection
        openSettings -> Page.Settings
        else -> Page.Profile
    }
    var stack by remember(initial) { mutableStateOf(listOf(initial)) }
    val page = stack.last()
    var host by remember { mutableStateOf(computer) }
    var target by remember { mutableStateOf(gateway) }
    var refresh by remember { mutableIntStateOf(0) }
    var switching by remember { mutableStateOf(false) }
    var switchFailed by remember { mutableStateOf(false) }
    var saving by remember { mutableStateOf(false) }
    var unconfirmed by remember(target, refresh) { mutableStateOf(false) }
    var confirmLogout by remember { mutableStateOf(false) }
    val usage = remember(target, refresh) { PreferenceRead<ProfileUsage>() }
    val policy = remember(target, refresh) { PreferenceRead<FollowUpRoute>() }
    val identity = remember(target, refresh) { PreferenceRead<WorkspaceIdentity>() }
    val directory = remember(gateway, refresh) { PreferenceRead<List<Computer>>() }
    val service = remember(gateway, refresh) { PreferenceRead<Unit>() }
    val device = LocalPreferences.current
    val owner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    fun push(destination: Page) { stack = stack + destination }
    fun back() {
        if (saving || switching) return
        if (stack.size > 1) stack = stack.dropLast(1) else onBack()
    }
    BackHandler { back() }
    LaunchedEffect(owner, directory, page) {
        if (page in listOf(Page.Profile, Page.Settings, Page.Connection, Page.Usage)) {
            owner.lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                launch { directory.load { gateway.preferencesComputers() } }
                if (page != Page.Usage) launch { service.load { gateway.checkConnections() } }
            }
        }
    }
    LaunchedEffect(owner, usage, page) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            if (saving) return@repeatOnLifecycle
            when (page) {
                Page.Profile, Page.Usage -> usage.load { target.profileUsage() }
                Page.Instructions -> identity.load { target.workspaceIdentity() }
                Page.Settings, Page.Policy -> {
                    unconfirmed = false
                    policy.load { target.sessionMessageSendPolicy() }
                }
                else -> Unit
            }
        }
    }
    Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        TalosHeader(stringResource(page.title), stringResource(R.string.chat_back), ::back, enabled = !saving && !switching) {
            if (page == Page.Usage) IconButton(onClick = { refresh++ }, enabled = !switching) {
                Icon(Icons.Default.Refresh, stringResource(R.string.pref_refresh))
            }
        }
        key(page) {
            val usageLoading = usage.data == null && usage.error == null
            PreferenceBody(page == Page.Usage, usageLoading, { if (!switching && !usageLoading) refresh++ }) {
                val online = directory.data?.count { it.available }?.let { stringResource(R.string.pref_online_count, it) }
                    ?: stringResource(R.string.pref_unknown)
                val connected = when {
                    service.data != null -> stringResource(R.string.pref_connected)
                    service.error != null -> stringResource(R.string.pref_disconnected)
                    else -> "…"
                }
                @Composable fun ComputerMenu() {
                    var expanded by remember { mutableStateOf(false) }
                    Box {
                        TextButton(onClick = { expanded = true }, enabled = !switching) {
                            Icon(Icons.Default.Laptop, null)
                            Text(host, Modifier.padding(horizontal = 6.dp).weight(1f, false), maxLines = 1,
                                overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                            Icon(Icons.Default.ExpandMore, stringResource(R.string.pref_choose))
                        }
                        DropdownMenu(expanded, { expanded = false }) {
                            directory.data.orEmpty().forEach { node ->
                                DropdownMenuItem(text = {
                                    Text(if (node.available) node.displayName
                                        else node.displayName + " · " + stringResource(R.string.pref_offline))
                                }, enabled = node.available, trailingIcon = {
                                    if (target.preferencesNodeId == node.nodeId) Icon(Icons.Default.Check, null)
                                }, onClick = {
                                    expanded = false
                                    switching = true
                                    switchFailed = false
                                    scope.launch {
                                        try {
                                            val next = gateway.preferencesFor(node)
                                            currentCoroutineContext().ensureActive()
                                            target = next
                                            host = node.displayName
                                            refresh++
                                        } catch (_: TalosException) {
                                            switchFailed = true
                                        } finally {
                                            switching = false
                                        }
                                    }
                                })
                            }
                            DropdownMenuItem({ Text(stringResource(R.string.pref_refresh)) }, {
                                expanded = false
                                switchFailed = false
                                refresh++
                            })
                        }
                    }
                    if (switching) LinearProgressIndicator()
                    if (switchFailed) Text(stringResource(R.string.pref_failed), color = TalosColors.gold)
                }
                when (page) {
                    Page.Profile -> {
                        Column(Modifier.fillMaxWidth().padding(vertical = 16.dp), horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            love.talos.ui.AccountAvatar(username, large = true)
                            Text(username, fontSize = 23.sp, fontWeight = FontWeight.SemiBold)
                            Text("Talos Cloud", color = TalosColors.muted)
                        }
                        UsageSummary(host, usage) { push(Page.Usage) }
                        Group {
                            Entry(Icons.Default.Laptop, R.string.pref_devices, online, onSwitch)
                            Entry(Icons.Default.Cloud, Page.Connection.title, connected) { push(Page.Connection) }
                            Entry(Icons.Default.Settings, Page.Settings.title) { push(Page.Settings) }
                        }
                        TextButton({ confirmLogout = true }, Modifier.align(Alignment.CenterHorizontally)) {
                            Text(stringResource(R.string.pref_logout), color = TalosColors.muted)
                        }
                    }
                    Page.Settings -> {
                        Text(stringResource(R.string.pref_device), color = TalosColors.muted)
                        Group {
                            Entry(Icons.Default.DarkMode, Page.Theme.title, stringResource(device.appearance.title)) { push(Page.Theme) }
                            Entry(Icons.Default.Language, Page.Locale.title, stringResource(device.language.title)) { push(Page.Locale) }
                        }
                        if (stackSettings()) {
                            Column {
                                Text(stringResource(R.string.pref_computer), color = TalosColors.muted)
                                ComputerMenu()
                            }
                        } else {
                            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                                Text(stringResource(R.string.pref_computer), color = TalosColors.muted)
                                Spacer(Modifier.weight(1f))
                                ComputerMenu()
                            }
                        }
                        if (!switching) Group {
                            val status = policy.data?.label ?: policy.error
                            Entry(Icons.Default.AddComment, Page.Policy.title, status?.let { stringResource(it) } ?: "…") { push(Page.Policy) }
                            Entry(Icons.Default.Description, Page.Instructions.title, stringResource(R.string.pref_readonly)) {
                                push(Page.Instructions)
                            }
                        }
                        Text(stringResource(R.string.pref_account), color = TalosColors.muted)
                        Group {
                            Entry(Icons.Default.Cloud, Page.Connection.title, connected) { push(Page.Connection) }
                            Entry(Icons.Default.Person, Page.Profile.title, username) {
                                stack = listOf(Page.Profile)
                            }
                        }
                    }
                    Page.Usage -> {
                        ComputerMenu()
                        if (!switching) usage.Render { UsageChart(it) }
                    }
                    Page.Connection -> {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            ProviderIcon("kernel", 42.dp)
                            Column {
                                Text("Talos Connections", fontWeight = FontWeight.SemiBold)
                                Text(gateway.serviceHost, color = TalosColors.muted)
                            }
                        }
                        if (service.error != null) Text(stringResource(R.string.pref_offline_service), color = TalosColors.gold)
                        else service.Render { Text(stringResource(R.string.pref_reachable), color = TalosColors.green) }
                        TextButton({ refresh++ }) { Text(stringResource(R.string.pref_recheck)) }
                        Text(stringResource(R.string.pref_devices) + " · " + online, color = TalosColors.muted)
                        directory.Render { devices ->
                            devices.forEach {
                                Row(Modifier.fillMaxWidth()) {
                                    Text(it.displayName, Modifier.weight(1f))
                                    Text(stringResource(if (it.available) R.string.pref_online else R.string.pref_offline),
                                        color = if (it.available) TalosColors.green else TalosColors.muted)
                                }
                            }
                        }
                        TextButton(onSwitch) { Text(stringResource(R.string.pref_choose)) }
                        Text(stringResource(R.string.pref_help), color = TalosColors.muted, fontSize = 14.sp)
                    }
                    Page.Theme -> AppearanceChoices(device)
                    Page.Locale -> Group {
                        Language.entries.forEach { option ->
                            Choice(option.title, option == device.language) { device.choose(option) }
                        }
                    }
                    Page.Instructions -> {
                        Text(host, color = TalosColors.muted)
                        identity.Render { doc ->
                            Text(doc.path, color = TalosColors.muted, fontSize = 13.sp)
                            SelectionContainer { Text(doc.content?.takeIf { it.isNotBlank() } ?: stringResource(R.string.pref_empty_instructions)) }
                        }
                        Text(stringResource(R.string.pref_edit_desktop), color = TalosColors.muted, fontSize = 13.sp)
                        TextButton({ refresh++ }) { Text(stringResource(R.string.pref_reload)) }
                    }
                    Page.Policy -> {
                        Text(stringResource(R.string.pref_scope, host), color = TalosColors.muted)
                        policy.Render { current ->
                            Group {
                                FollowUpRoute.entries.forEach { route ->
                                    Choice(route.label, current == route, !saving && !unconfirmed,
                                        if (route == FollowUpRoute.STEER) R.string.pref_steer_desc else R.string.pref_queue_desc) {
                                        if (current != route && !saving && !unconfirmed) {
                                            saving = true
                                            scope.launch {
                                                try {
                                                    target.setFollowUpPolicy(route, current)
                                                    policy.data = route
                                                } catch (failure: TalosException) {
                                                    if (failure.accessDenied) {
                                                        policy.data = null
                                                        policy.error = R.string.pref_denied
                                                    } else unconfirmed = true
                                                } finally {
                                                    saving = false
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if (saving) Text(stringResource(R.string.pref_saving))
                        if (unconfirmed) Text(stringResource(R.string.pref_unconfirmed), color = TalosColors.gold)
                        TextButton({ refresh++ }, enabled = !saving) { Text(stringResource(R.string.pref_reload)) }
                    }
                }
            }
        }
    }
    if (confirmLogout) AlertDialog(onDismissRequest = { confirmLogout = false },
        title = { Text(stringResource(R.string.pref_confirm)) },
        dismissButton = { TextButton({ confirmLogout = false }) { Text(stringResource(R.string.pref_cancel)) } },
        confirmButton = {
            TextButton({ confirmLogout = false; onLogout() }) {
                Text(stringResource(R.string.pref_logout), color = MaterialTheme.colorScheme.error)
            }
        })
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun PreferenceBody(usage: Boolean, loading: Boolean, refresh: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    @Composable fun Body() {
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp), content = content)
    }
    if (usage) PullToRefreshBox(loading, refresh, Modifier.fillMaxSize()) { Body() }
    else Body()
}

private val FollowUpRoute.label get() = if (this == FollowUpRoute.STEER) R.string.pref_steer else R.string.pref_queue

@Composable
private fun Group(content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(18.dp)).background(TalosColors.panel), content = content)
}

@Composable
private fun stackSettings() =
    LocalConfiguration.current.screenWidthDp / LocalDensity.current.fontScale < 370

@Composable
private fun Entry(icon: ImageVector, title: Int, status: String = "", click: () -> Unit) {
    Row(Modifier.fillMaxWidth().clickable(onClick = click).heightIn(min = 60.dp).padding(14.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Icon(icon, null, tint = TalosColors.dim)
        if (status.isNotEmpty() && stackSettings()) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(stringResource(title))
                Text(status, color = TalosColors.muted, fontSize = 14.sp)
            }
        } else {
            Text(stringResource(title), Modifier.weight(1f))
            if (status.isNotEmpty()) Text(status, Modifier.widthIn(max = 126.dp), color = TalosColors.muted, fontSize = 14.sp)
        }
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = TalosColors.muted)
    }
}

@Composable
private fun Choice(title: Int, selected: Boolean, enabled: Boolean = true, hint: Int? = null, click: () -> Unit) {
    Row(Modifier.fillMaxWidth().selectable(selected, enabled, onClick = click).heightIn(min = 60.dp).padding(14.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Column(Modifier.weight(1f)) {
            Text(stringResource(title))
            if (hint != null) Text(stringResource(hint), color = TalosColors.muted, fontSize = 13.sp)
        }
        if (selected) Icon(Icons.Default.Check, null, tint = TalosColors.blue)
    }
}

@Composable
private fun AppearanceChoices(device: DevicePreferences) {
    Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
        Appearance.entries.forEach { option ->
            val selected = option == device.appearance
            Column(Modifier.weight(1f).selectable(selected) { device.choose(option) },
                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Box(Modifier.fillMaxWidth().height(110.dp).clip(RoundedCornerShape(16.dp))
                    .background(if (selected) TalosColors.blue else TalosColors.line).padding(2.dp)
                    .clip(RoundedCornerShape(14.dp))) {
                    Row(Modifier.fillMaxSize()) {
                        if (option != Appearance.Dark) Box(Modifier.fillMaxHeight().weight(1f).background(Color(0xfff6f6f6)))
                        if (option != Appearance.Light) Box(Modifier.fillMaxHeight().weight(1f).background(Color(0xff101010)))
                    }
                    Column(Modifier.fillMaxSize().padding(10.dp), verticalArrangement = Arrangement.spacedBy(9.dp, Alignment.CenterVertically)) {
                        for (line in 0..2) {
                            Box(Modifier.align(if (line == 1) Alignment.End else Alignment.Start)
                                .fillMaxWidth(if (line == 2) 0.48f else 0.7f).height(12.dp)
                                .background(if (line == 1) Color(0xff5381bc) else Color.Gray.copy(alpha = 0.5f), CircleShape))
                        }
                    }
                }
                Text(stringResource(option.title), color = if (selected) TalosColors.ink else TalosColors.muted)
            }
        }
    }
}

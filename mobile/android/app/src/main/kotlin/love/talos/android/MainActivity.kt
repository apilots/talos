package love.talos.android

import android.content.ActivityNotFoundException
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.net.toUri
import androidx.core.view.WindowCompat
import androidx.compose.ui.graphics.luminance
import love.talos.ui.TalosColors
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import love.talos.account.AccountPhase
import love.talos.account.AccountAction
import love.talos.home.TeamDirectoryFrame
import love.talos.account.AccountScreen
import love.talos.home.HomeScreen
import love.talos.home.HomeBrowseState
import love.talos.home.HomeSource
import love.talos.home.ProjectState
import love.talos.home.ComputerChooser
import love.talos.account.AccountComputer
import love.talos.sdk.SessionSummary
import love.talos.sdk.SideChat
import love.talos.sdk.ProviderSettings
import love.talos.sdk.TalosException
import kotlinx.coroutines.launch
import love.talos.sdk.TalosClient
import love.talos.sessions.*
import love.talos.storage.DeviceVault

class MainActivity : ComponentActivity() {
    private val model by viewModels<AccountModel> {
        viewModelFactory {
            initializer { AccountModel(TalosClient.production(), DeviceVault(applicationContext)) }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            PreferencesTheme {
                // The in-app appearance can override the device's preferred theme.
                val lightSurface = TalosColors.base.luminance() > 0.5f
                SideEffect {
                    WindowCompat.getInsetsController(window, window.decorView).apply {
                        isAppearanceLightStatusBars = lightSurface
                        isAppearanceLightNavigationBars = lightSurface
                    }
                }
                LaunchedEffect(model) {
                    lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                        model.requests.collect { request ->
                            model.open(request) { url ->
                                try {
                                    startActivity(Intent(Intent.ACTION_VIEW, url.toUri()).addCategory(Intent.CATEGORY_BROWSABLE))
                                    true
                                } catch (_: ActivityNotFoundException) { false }
                                catch (_: SecurityException) { false }
                            }
                        }
                    }
                }
                val account by model.account.collectAsStateWithLifecycle()
                val workspace by model.workspace.collectAsStateWithLifecycle()
                val owner = workspace
                if (owner == null || account.phase != AccountPhase.Directory) AccountScreen(account, model::perform)
                else key(owner) {
                    if (account.refreshing) {
                        Dialog({}, DialogProperties(dismissOnBackPress = false, dismissOnClickOutside = false)) {
                            androidx.compose.material3.CircularProgressIndicator()
                        }
                    }
                    Sessions(owner, account.computers, account.username.orEmpty(), model::computers,
                        { model.perform(AccountAction.Refresh) }) { model.logout() }
                }
            }
        }
    }

    override fun onStart() {
        super.onStart()
        model.visible(true)
    }

    override fun onStop() {
        model.visible(false)
        super.onStop()
    }
}

@Composable
private fun Sessions(root: Workspace, directory: List<AccountComputer>, username: String, switch: () -> Unit, recheck: () -> Unit, logout: () -> Unit) {
    val hosts = directory.distinctBy { it.id }
    val routes = remember(root) { SessionRoutes(root.computer.id) }
    val combined = routes.combined
    val requested = routes.requested
    val peers = remember { mutableStateMapOf(root.computer.id to root) }
    val failures = remember { mutableStateMapOf<String, Boolean>() }
    var refresh by remember { mutableIntStateOf(0) }
    val online = hosts.filter { it.available }.mapTo(mutableSetOf()) { it.id }
    val owner = peers[routes.selected]?.takeIf { routes.selected in online } ?: root
    LaunchedEffect(directory, combined, refresh, requested) {
        root.retainPeers(online)
        peers.keys.toList().filterNot { it in online }.forEach { peers.remove(it) }
        if (routes.selected !in online) {
            routes.selected = root.computer.id
            routes.home()
        }
        if (requested != null && requested !in online) routes.cancelRequest(requested)
        hosts.filter { it.available && it.id !in peers && (combined || requested == it.id) }.forEach { host ->
            launch {
                failures.remove(host.id)
                try {
                    peers[host.id] = root.peer(host)
                } catch (_: TalosException) {
                    failures[host.id] = true
                    routes.cancelRequest(host.id)
                }
            }
        }
    }
    val requestedPeer = requested?.takeIf { it in online }?.let { peers[it] }
    LaunchedEffect(requestedPeer, requested) {
        if (requestedPeer != null) routes.connected(requestedPeer)
    }
    val browse = remember(root, combined, if (combined) null else owner) { HomeBrowseState() }
    key(owner) {
        SessionDestination(owner, username, switch, logout, recheck, browse, routes, hosts, peers, failures) { refresh++ }
    }
}

@Composable
private fun SessionDestination(
    owner: Workspace, username: String, switch: () -> Unit, logout: () -> Unit, recheck: () -> Unit,
    browse: HomeBrowseState, routes: SessionRoutes, hosts: List<AccountComputer>, peers: Map<String, Workspace>,
    failures: Map<String, Boolean>, reload: () -> Unit,
) {
    val list by owner.list.collectAsStateWithLifecycle()
    val current by owner.chat.collectAsStateWithLifecycle()
    val navigation = rememberSaveableStateHolder()
    val section = routes.section
    val choice = routes.choice
    val home = routes::home
    val detail = current
    if (detail == null) {
        when (section) {
            Section.ACCOUNT, Section.SETTINGS, Section.CONNECTION -> {
                PreferencesScreen(owner.gateway, owner.computer.name, username, switch, logout, home,
                    openSettings = section == Section.SETTINGS, openConnection = section == Section.CONNECTION)
                return
            }
            Section.WORKSPACE -> routes.tool?.let {
                WorkspaceScreen(owner.gateway, owner.computer.name, it, owner::enter, owner::newAutomation,
                    owner::insertFile, home)
                return
            }
            Section.HOME -> Unit
        }
        val projects by owner.projects.collectAsStateWithLifecycle()
        val destination = if (projects.searching) "projectSearch" else projects.opened?.let { "project/${it.id}" } ?: if (projects.catalog) "projects" else "home"
        val aggregate = routes.combined && destination == "home"
        val sources = if (aggregate || choice != null) hosts.map { host ->
            key(host.id) {
                val peer = peers[host.id]?.takeIf { host.available }
                val feed = peer?.list?.collectAsStateWithLifecycle()?.value
                val state = peer?.projects?.collectAsStateWithLifecycle()?.value ?: ProjectState()
                val label = if (hosts.count { it.name == host.name } > 1) host.name + " · " + host.id else host.name
                HomeSource(host.id, label, feed?.rows.orEmpty(), state,
                    feed?.loading ?: (failures[host.id] != true), feed?.failed ?: (failures[host.id] == true),
                    feed?.cursor != null, { if (peer == null) reload() else peer.refresh() },
                    { peer?.more() }, { row ->
                        if (peer != null && peers[host.id] === peer) {
                            peer.open(row)
                            if (peer.chat.value != null) routes.selected = host.id
                        }
                    }, host.available, peer?.let { it::containsMessage })
            }
        } else emptyList()
        if (section == Section.WORKSPACE) {
            WorkspaceLauncher(home, { routes.section = Section.SETTINGS }) { routes.selectTool(owner, it) }
        }
        if (choice != null) ComputerChooser(sources, choice == Choose.Directory, switch, { id ->
            if (id == null && choice == Choose.Directory) {
                routes.combined = true
                routes.choose(null)
            } else if (id != null && hosts.any { it.id == id && it.available }) {
                routes.request(id)
                if (failures[id] == true) reload()
            }
        }, { routes.choose(null) }, onRefresh = recheck)
        if (routes.teamTab && destination == "home") {
            val chats = { routes.teamTab = false; routes.home() }
            val teams = if (aggregate) sources.map { source ->
                val peer = peers[source.id]?.takeIf { source.online }
                TeamSource(source.id, source.name, peer?.let { TeamAccess(it.gateway, it.teamDrafts) },
                    source.online, failures[source.id] == true, reload)
            } else listOf(TeamSource(owner.computer.id, owner.computer.name, TeamAccess(owner.gateway, owner.teamDrafts)))
            TeamsScreen(teams, aggregate, routes.teamQuery.orEmpty(), chats) { content ->
                TeamDirectoryFrame(username, if (aggregate) stringResource(love.talos.home.R.string.home_all) else owner.computer.name,
                    stringResource(love.talos.sessions.R.string.team_search), routes.teamQuery, { routes.teamQuery = it },
                    { routes.section = Section.ACCOUNT }, { routes.choose(Choose.Directory) }, chats,
                    { routes.section = Section.WORKSPACE }, content)
            }
            return
        }
        var preview by remember(destination, aggregate) { mutableStateOf<Pair<Workspace, SessionSummary>?>(null) }
        preview?.let { (source, session) ->
            val id = source.computer.id
            if (peers[id] === source && hosts.any { it.id == id && it.available }) {
                val projectState by source.projects.collectAsStateWithLifecycle()
                val editable = session.projectId == null || projectState.run {
                    val project = opened?.takeIf { it.id == session.projectId && !searching }
                        ?: rows.find { it.id == session.projectId }
                    project?.available == true
                }
                SessionPreview(source.gateway, session, source.computer.name, source::refresh, editable) { preview = null }
            } else {
                SideEffect { preview = null }
            }
        }
        navigation.SaveableStateProvider(destination) {
            HomeScreen(username, if (aggregate) stringResource(love.talos.home.R.string.home_all) else owner.computer.name,
                list.rows, list.loading, list.failed, list.cursor != null,
                { routes.choose(Choose.Directory) }, logout,
                { if (aggregate) { reload(); sources.filter { it.id in peers }.forEach { it.refresh() } } else owner.refresh() },
                owner::more, owner::open, { if (aggregate) routes.choose(Choose.Chat) else owner.open() }, projects, owner,
                onPreview = { id, session ->
                    val source = if (id == null) owner else peers[id]
                    if (source != null) preview = source to session
                },
                profile = { routes.section = Section.ACCOUNT }, connection = { routes.section = Section.CONNECTION },
                teams = { routes.teamTab = true },
                workspace = { routes.section = Section.WORKSPACE },
                sources = if (aggregate) sources else null, computerId = owner.computer.id, containsMessage = owner::containsMessage, browse = browse)
        }
    } else {
        BackHandler { owner.back() }
        val view by detail.chat.collectAsStateWithLifecycle()
        key(detail) {
            val computer = listOfNotNull(detail.project?.name?.takeIf { it.isNotBlank() }, owner.computer.name).joinToString(" · ")
            val online = owner.computer.available
            val sides = rememberSides(detail, view, online, computer)
            ConversationScreen(detail, view, computer, online, owner::back, owner::enter, sides)
        }
    }
}

@Composable
internal fun ConversationScreen(
    detail: Conversation, view: Chat, computer: String, online: Boolean, back: () -> Unit,
    onOpen: (SessionSummary?) -> Unit = {}, sides: SideControls? = null, sideInfo: SideChat? = null,
    inherited: ProviderSettings? = null, appendAnswer: (() -> Unit)? = null,
    mainStatus: MainChatStatus? = null, onMainStatus: (() -> Unit)? = null,
) {
    ChatScreen(
        title = detail.row?.title.orEmpty(), computer = computer,
        side = detail.side != null, sideInfo = sideInfo, inherited = inherited, sides = sides, appendAnswer = appendAnswer,
        mainStatus = mainStatus, onMainStatus = onMainStatus,
        provider = detail.row?.providerKind ?: view.options?.provider ?: "kernel",
        options = view.options, gitPlacement = view.gitPlacement, projectId = detail.projectId,
        onOptions = detail::changeOptions, onPlacement = detail::changePlacement, snapshot = view.snapshot,
        gateway = detail.gateway, sessionId = view.sessionId, revision = view.revision,
        mode = view.mode, onMode = detail::changeMode, onFollowUp = detail::send,
        draft = view.draft, isNew = view.sessionId == null,
        loading = view.loading, sending = view.sending, stopping = view.stopping,
        offline = !online, pendingText = view.pending,
        error = view.problem?.let { stringResource(it.message) },
        onOlder = detail::older, loadingOlder = view.loadingOlder, olderFailed = view.olderFailed,
        onOpen = onOpen, onDeleted = { detail.deleted(); back() },
        onBack = back, onDraft = detail::edit, onSend = detail::send,
        onStop = detail::stop, onRetry = detail::retry,
        onWithdraw = detail::withdraw, withdrawing = view.withdrawing,
        withdrawal = view.withdrawalFeedback?.outcome,
        withdrawalFailed = view.withdrawalFeedback?.let { it.outcome == null } == true,
        canRetry = view.problem != Problem.ACCESS,
        submitting = view.submitting, unconfirmedAction = view.unconfirmedAction, onAnswer = detail::respond,
        attachments = view.files, onAttach = detail::attach, onRemoveAttachment = detail::remove,
        computerFiles = detail::computerFiles, sessionFiles = detail::sessionFiles,
        uploadAttachment = detail::upload, loadAttachment = detail::download,
        resolveAttachment = detail::resolveFile, onUploadBusy = detail::uploadBusy,
    )
    view.confirmPermission?.let { mode ->
        PermissionConfirmationDialog(
            mode,
            sideInfo?.title?.ifBlank { sideInfo.id } ?: detail.row?.title?.ifBlank { view.sessionId.orEmpty() },
            detail.row?.providerKind ?: view.options?.provider ?: "kernel",
            computer,
            detail::dismissPermissionConfirmation,
            sending = true,
        ) { detail.confirmPermission(mode) }
    }
}

private val Problem.message: Int get() = when (this) {
    Problem.READ -> R.string.history_error
    Problem.ACCESS -> R.string.access_error
    Problem.SEND -> R.string.send_error
    Problem.UNCONFIRMED -> R.string.unknown_error
    Problem.STOP -> R.string.stop_error
    Problem.STORAGE -> R.string.storage_error
}

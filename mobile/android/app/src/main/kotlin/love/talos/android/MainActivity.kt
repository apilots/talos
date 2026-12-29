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
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import love.talos.account.AccountPhase
import love.talos.account.AccountScreen
import love.talos.home.HomeScreen
import love.talos.home.HomeBrowseState
import love.talos.home.HomeSource
import love.talos.home.ProjectState
import love.talos.home.ComputerChooser
import love.talos.account.AccountComputer
import love.talos.sdk.TalosException
import kotlinx.coroutines.launch
import love.talos.sdk.Talos
import love.talos.sessions.*
import love.talos.storage.DeviceVault

class MainActivity : ComponentActivity() {
    private val model by viewModels<AccountModel> {
        viewModelFactory {
            initializer { AccountModel(Talos.production(), DeviceVault(applicationContext)) }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            PreferencesTheme {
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
                    Sessions(owner, account.computers, account.username.orEmpty(), model::computers) { model.logout() }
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

private enum class Section { HOME, ACCOUNT, TEAMS, WORKSPACE }

private enum class Choose { DIRECTORY, CHAT, WORKSPACE, TEAMS }

@Composable
private fun Sessions(root: Workspace, directory: List<AccountComputer>, username: String, switch: () -> Unit, logout: () -> Unit) {
    val hosts = directory.distinctBy { it.id }
    var combined by remember { mutableStateOf(false) }
    var choice by remember { mutableStateOf<Choose?>(null) }
    var selected by remember { mutableStateOf(root.computer.id) }
    var requested by remember { mutableStateOf<String?>(null) }
    val peers = remember { mutableStateMapOf(root.computer.id to root) }
    val failures = remember { mutableStateMapOf<String, Boolean>() }
    var refresh by remember { mutableIntStateOf(0) }
    val online = hosts.filter { it.available }.mapTo(mutableSetOf()) { it.id }
    val owner = peers[selected]?.takeIf { selected in online } ?: root
    val sectionState = remember { mutableStateOf(Section.HOME) }
    LaunchedEffect(directory, combined, refresh, requested) {
        root.retainPeers(online)
        peers.keys.toList().filterNot { it in online }.forEach { peers.remove(it) }
        if (selected !in online) {
            selected = root.computer.id
            sectionState.value = Section.HOME
        }
        if (combined || requested != null) {
            hosts.filter { it.available && it.id !in peers && (combined || requested == it.id) }.forEach { host ->
                launch {
                    failures.remove(host.id)
                    try {
                        peers[host.id] = root.peer(host)
                        if (requested == host.id && choice == Choose.DIRECTORY) {
                            selected = host.id
                            requested = null
                            choice = null
                            combined = false
                        }
                    } catch (_: TalosException) {
                        failures[host.id] = true
                    }
                }
            }
        }
    }
    val browse = remember(root, combined, if (combined) null else owner) { HomeBrowseState() }
    key(owner) {
        SessionDestination(owner, username, switch, logout, browse, combined, hosts, peers, failures, choice, sectionState,
            { choice = it; requested = null }, { selected = it }, { combined = it },
            { requested = it; refresh++ })
    }
}

@Composable
private fun SessionDestination(
    owner: Workspace, username: String, switch: () -> Unit, logout: () -> Unit,
    browse: HomeBrowseState, combined: Boolean, hosts: List<AccountComputer>, peers: Map<String, Workspace>, failures: Map<String, Boolean>,
    choice: Choose?, sectionState: MutableState<Section>, choose: (Choose?) -> Unit, select: (String) -> Unit, combine: (Boolean) -> Unit, reload: (String?) -> Unit,
) {
    val list by owner.list.collectAsStateWithLifecycle()
    val current by owner.chat.collectAsStateWithLifecycle()
    val navigation = rememberSaveableStateHolder()
    var section by sectionState
    val home = { section = Section.HOME }
    val detail = current
    if (detail == null) {
        when (section) {
            Section.ACCOUNT -> { PreferencesScreen(owner.gateway, owner.computer.name, username, switch, logout, home); return }
            Section.TEAMS -> { TeamsScreen(owner.gateway, owner.computer.name, home, owner.teamDrafts); return }
            Section.WORKSPACE -> { WorkspaceScreen(owner.gateway, owner.computer.name, owner::enter,
                { home(); owner.showProjects() }, home); return }
            Section.HOME -> Unit
        }
        val projects by owner.projects.collectAsStateWithLifecycle()
        val destination = projects.opened?.let { "project/${it.id}" } ?: if (projects.catalog) "projects" else "home"
        val aggregate = combined && destination == "home"
        val sources = if (aggregate || choice != null) hosts.map { host ->
            key(host.id) {
                val peer = peers[host.id]?.takeIf { host.available }
                val feed = peer?.list?.collectAsStateWithLifecycle()?.value
                val state = peer?.projects?.collectAsStateWithLifecycle()?.value ?: ProjectState()
                val label = if (hosts.count { it.name == host.name } > 1) host.name + " · " + host.id else host.name
                HomeSource(host.id, label, feed?.rows.orEmpty(), state,
                    feed?.loading ?: (failures[host.id] != true), feed?.failed ?: (failures[host.id] == true),
                    feed?.cursor != null, { if (peer == null) reload(null) else peer.refresh() },
                    { peer?.more() }, { row ->
                        if (peer != null && peers[host.id] === peer) {
                            peer.open(row)
                            if (peer.chat.value != null) select(host.id)
                        }
                    }, host.available, peer?.let { it::containsMessage })
            }
        } else emptyList()
        if (choice != null) ComputerChooser(sources, choice == Choose.DIRECTORY, switch, { id ->
            if (id == null) {
                combine(true)
                choose(null)
            } else {
                val peer = peers[id]
                if (peer != null && hosts.any { it.id == id && it.available }) {
                    select(id)
                    choose(null)
                    when (choice) {
                        Choose.DIRECTORY -> combine(false)
                        Choose.CHAT -> peer.open()
                        Choose.WORKSPACE -> section = Section.WORKSPACE
                        Choose.TEAMS -> section = Section.TEAMS
                    }
                } else reload(id)
            }
        }, { choose(null) })
        navigation.SaveableStateProvider(destination) {
            HomeScreen(username, if (aggregate) stringResource(love.talos.home.R.string.home_all) else owner.computer.name,
                list.rows, list.loading, list.failed, list.cursor != null,
                { choose(Choose.DIRECTORY) }, logout,
                { if (aggregate) { reload(null); sources.forEach { it.refresh() } } else owner.refresh() },
                owner::more, owner::open, { if (aggregate) choose(Choose.CHAT) else owner.open() }, projects, owner,
                profile = { section = Section.ACCOUNT },
                teams = { if (aggregate) choose(Choose.TEAMS) else section = Section.TEAMS },
                workspace = { if (aggregate) choose(Choose.WORKSPACE) else section = Section.WORKSPACE },
                sources = if (aggregate) sources else null, computerId = owner.computer.id, containsMessage = owner::containsMessage, browse = browse)
        }
    } else {
        BackHandler { owner.back() }
        val view by detail.chat.collectAsStateWithLifecycle()
        key(detail) {
            ChatScreen(
                title = detail.row?.title.orEmpty(), computer = listOfNotNull(detail.project?.name?.takeIf { it.isNotBlank() }, owner.computer.name).joinToString(" · "),
                provider = detail.row?.providerKind ?: view.options?.provider ?: "kernel",
                options = view.options, gitPlacement = view.gitPlacement, projectId = detail.row?.projectId ?: detail.project?.id,
                onOptions = detail::changeOptions, onPlacement = detail::changePlacement, snapshot = view.snapshot,
                gateway = detail.gateway, sessionId = view.sessionId, revision = view.revision,
                mode = view.mode, onMode = detail::changeMode, onFollowUp = detail::send,
                draft = view.draft, isNew = view.sessionId == null,
                loading = view.loading, sending = view.sending, stopping = view.stopping,
                offline = !owner.computer.available, pendingText = view.pending,
                error = view.problem?.let { stringResource(it.message) },
                onOlder = detail::older, loadingOlder = view.loadingOlder, olderFailed = view.olderFailed,
                onOpen = owner::enter, onDeleted = { detail.deleted(); owner.back() },
                onBack = owner::back, onDraft = detail::edit, onSend = detail::send,
                onStop = detail::stop, onRetry = detail::retry,
                canRetry = view.problem != Problem.ACCESS,
                submitting = view.submitting, unconfirmedAction = view.unconfirmedAction, onAnswer = detail::respond,
                attachments = view.files, onAttach = detail::attach, onRemoveAttachment = detail::remove,
                computerFiles = detail::computerFiles, sessionFiles = detail::sessionFiles,
                uploadAttachment = detail::upload, loadAttachment = detail::download,
                resolveAttachment = detail::resolveFile, onUploadBusy = detail::uploadBusy,
            )
        }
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

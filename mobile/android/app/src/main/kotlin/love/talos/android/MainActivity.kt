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
import androidx.core.net.toUri
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import love.talos.account.AccountScreen
import love.talos.home.HomeScreen
import love.talos.sdk.Talos
import love.talos.sessions.ChatScreen
import love.talos.storage.DeviceVault
import love.talos.ui.TalosTheme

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
            TalosTheme {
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
                if (owner == null) AccountScreen(account, model::perform)
                else key(owner) {
                    Sessions(owner, account.username.orEmpty(), model::computers) { model.logout() }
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
private fun Sessions(owner: Workspace, username: String, switch: () -> Unit, logout: () -> Unit) {
    val list by owner.list.collectAsStateWithLifecycle()
    val current by owner.chat.collectAsStateWithLifecycle()
    val navigation = rememberSaveableStateHolder()
    val detail = current
    if (detail == null) {
        val projects by owner.projects.collectAsStateWithLifecycle()
        val destination = projects.opened?.let { "project/${it.id}" } ?: if (projects.catalog) "projects" else "home"
        navigation.SaveableStateProvider(destination) {
            HomeScreen(username, owner.computer.name, list.rows, list.loading, list.failed, list.cursor != null,
                switch, logout, owner::refresh, owner::more, owner::open, { owner.open() }, projects, owner)
        }
    } else {
        BackHandler { owner.back() }
        val view by detail.chat.collectAsStateWithLifecycle()
        key(detail) {
            ChatScreen(
                title = detail.row?.title.orEmpty(), computer = listOfNotNull(detail.project?.name?.takeIf { it.isNotBlank() }, owner.computer.name).joinToString(" · "),
                provider = detail.row?.providerKind ?: "kernel", snapshot = view.snapshot,
                draft = view.draft, isNew = view.sessionId == null,
                loading = view.loading, sending = view.sending, stopping = view.stopping,
                offline = !owner.computer.available, pendingText = view.pending,
                error = view.problem?.let { stringResource(it.message) },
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

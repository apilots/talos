package love.talos.sessions

import android.content.ClipData
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import love.talos.ui.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import love.talos.sdk.Gateway
import love.talos.sdk.SessionActionState
import love.talos.sdk.SessionSummary
import love.talos.sdk.SessionManagement
import love.talos.sdk.TalosException
import java.util.UUID

@Composable
internal fun rememberSessionActions(
    gateway: Gateway,
    sessionId: String,
    projectId: String?,
    computer: String,
    enabled: Boolean,
    revision: Int,
    onOpen: (SessionSummary?) -> Unit,
    onDeleted: () -> Unit,
    onChanged: () -> Unit = {},
): SessionActions = key(gateway, sessionId, projectId) {
    val scope = rememberCoroutineScope()
    val open by rememberUpdatedState(onOpen)
    val deleted by rememberUpdatedState(onDeleted)
    val changed by rememberUpdatedState(onChanged)
    val allowed = rememberUpdatedState(enabled)
    val actions = remember {
        SessionActions(scope, gateway, sessionId, projectId, allowed, { open(it) }, { deleted() }, { changed() })
    }
    actions.Observe(revision, computer)
    actions
}

internal class SessionForks(
    private val gateway: SessionManagement,
    private val id: String,
    private val projectId: String?,
    private val load: suspend (String) -> SessionSummary,
) {
    private val requests = mutableMapOf<String, String>()

    suspend fun create(turnId: String): SessionSummary {
        // A lost write response or child read must not create duplicate forks.
        val request = requests.getOrPut(turnId) { UUID.randomUUID().toString() }
        val child = gateway.forkSession(id, projectId, turnId, request)
        currentCoroutineContext().ensureActive()
        val branch = load(child)
        currentCoroutineContext().ensureActive()
        if (branch.id != child || child == id || branch.projectId != projectId) {
            throw TalosException(TalosException.Reason.FORBIDDEN)
        }
        requests.remove(turnId)
        return branch
    }
}

internal class SessionActions(
    private val scope: CoroutineScope,
    private val gateway: Gateway,
    private val id: String,
    private val projectId: String?,
    private val enabled: State<Boolean>,
    private val open: (SessionSummary?) -> Unit,
    private val deleted: () -> Unit,
    private val changed: () -> Unit,
) {
    private var metadata by mutableStateOf<SessionActionState?>(null)
    private var working by mutableStateOf(false)
    private var failed by mutableStateOf(false)
    private var refresh by mutableIntStateOf(0)
    private var deleting by mutableStateOf(false)
    private var editing by mutableStateOf(false)
    private var error by mutableIntStateOf(0)
    private val forks = SessionForks(gateway, id, projectId, gateway::workspaceSession)
    private val available get() = enabled.value && !working
    val showingDialog get() = editing || deleting || error != 0
    val modelId get() = metadata?.modelId
    val permission get() = metadata?.permission
    val title get() = metadata?.title?.takeUnless { it.isBlank() || it == "Untitled Session" }

    private fun change(failure: Int = R.string.session_change_error, block: suspend CoroutineScope.() -> Unit) {
        if (!available || metadata == null) return
        working = true
        scope.launch {
            try {
                block()
            } catch (_: TalosException) {
                error = failure
            } finally {
                working = false
            }
        }
    }

    // ReplyInfo is emitted only for the final textual reply of a completed turn.
    fun forkAction(turnId: String): (() -> Unit)? {
        if (metadata?.canFork != true || !available || turnId.isBlank()) return null
        return {
            change(R.string.session_fork_error) {
                val branch = forks.create(turnId)
                ensureActive()
                open(branch)
            }
        }
    }

    @Composable
    fun Menu(close: () -> Unit) {
        DropdownMenuItem(text = { Text(stringResource(R.string.chat_new)) },
            leadingIcon = { Icon(Icons.Default.Add, null) }, enabled = available,
            onClick = { close(); open(null) })
        QuickActions(close)
        DropdownMenuItem(text = { Text(stringResource(R.string.session_delete), color = MaterialTheme.colorScheme.error) },
            leadingIcon = { Icon(Icons.Default.Delete, null) }, enabled = available && metadata != null,
            onClick = { close(); deleting = true })
        HorizontalDivider()
    }

    @Composable
    fun QuickActions(close: () -> Unit, copied: () -> Unit = {}) {
        val clipboard = LocalClipboard.current
        val current = metadata
        if (current != null) {
            DropdownMenuItem(text = { Text(stringResource(R.string.session_rename)) },
                leadingIcon = { Icon(Icons.Default.Edit, null) }, enabled = available,
                onClick = { close(); editing = true })
            DropdownMenuItem(text = { Text(stringResource(if (current.pinned) R.string.session_unpin else R.string.session_pin)) },
                leadingIcon = { Icon(Icons.Default.PushPin, null) }, enabled = available,
                onClick = {
                    close()
                    change {
                        gateway.setPinned(id, !current.pinned)
                        ensureActive()
                        metadata = current.copy(pinned = !current.pinned)
                        changed()
                    }
                })
        } else if (failed) {
            DropdownMenuItem(text = { Text(stringResource(R.string.chat_retry)) },
                leadingIcon = { Icon(Icons.Default.Refresh, null) }, enabled = available, onClick = { refresh++ })
        }
        DropdownMenuItem(text = { Text(stringResource(R.string.session_copy_id)) },
            leadingIcon = { Icon(Icons.Default.ContentCopy, null) }, onClick = {
                scope.launch {
                    clipboard.setClipEntry(ClipEntry(ClipData.newPlainText(null, id)))
                    copied()
                }
                close()
            })
    }

    @Composable
    fun Observe(revision: Int, computer: String) {
        LaunchedEffect(revision, refresh, available) {
            if (!available) {
                deleting = false
                editing = false
                if (working) return@LaunchedEffect
            }
            try {
                val result = gateway.sessionActions(id, projectId)
                ensureActive()
                metadata = result
                failed = false
            } catch (_: TalosException) {
                failed = true
                metadata = null
                deleting = false
                editing = false
            }
        }
        if (error != 0) AlertDialog(onDismissRequest = { error = 0 }, text = { Text(stringResource(error)) },
            confirmButton = { TextButton({ error = 0 }) { Text(stringResource(R.string.attach_close)) } })
        if (deleting) AlertDialog(onDismissRequest = { deleting = false },
            title = { Text(stringResource(R.string.session_confirm_delete)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text((title ?: id) + " · " + computer)
                    Text(stringResource(R.string.session_warning))
                }
            },
            dismissButton = { TextButton({ deleting = false }) { Text(stringResource(R.string.workspace_cancel)) } },
            confirmButton = {
                TextButton({
                    deleting = false
                    change {
                        gateway.deleteSession(id)
                        ensureActive()
                        deleted()
                    }
                }, enabled = available && metadata != null) {
                    Text(stringResource(R.string.session_delete), color = MaterialTheme.colorScheme.error)
                }
            })
        if (editing) {
            var value by remember { mutableStateOf(title.orEmpty()) }
            val name = value.trim()
            AlertDialog(onDismissRequest = { editing = false },
                title = { Text(stringResource(R.string.session_rename)) },
                text = {
                    OutlinedTextField(value, { value = it }, Modifier.fillMaxWidth(), singleLine = true,
                        label = { Text(stringResource(R.string.session_title)) })
                },
                dismissButton = { TextButton({ editing = false }) { Text(stringResource(R.string.workspace_cancel)) } },
                confirmButton = {
                    TextButton({
                        editing = false
                        change {
                            val saved = gateway.renameSession(id, name, projectId)
                            ensureActive()
                            metadata = metadata?.copy(title = saved)
                            changed()
                        }
                    }, enabled = available && metadata != null && name.isNotEmpty() && name != title && name != "Untitled Session") {
                        Text(stringResource(R.string.session_save))
                    }
                })
        }
    }
}

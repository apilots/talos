package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import love.talos.sdk.*
import love.talos.ui.TalosColors

@Composable
internal fun GitNotice(gateway: Gateway, sessionId: String, enabled: Boolean) = key(gateway, sessionId) {
    var open by remember { mutableStateOf(false) }
    var state by remember { mutableStateOf<GitWorktree?>(null) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(enabled, open, lifecycle) {
        if (!enabled || open) return@LaunchedEffect
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (isActive) {
                try {
                    state = gateway.worktree(sessionId)
                } catch (_: TalosException) {
                    // Older computers need not expose worktree management.
                    state = null
                }
                delay(if (state?.unavailable == true || state?.removal?.state == "approved") 5_000L else 30_000L)
            }
        }
    }
    val label = when {
        state?.unavailablePath != null -> R.string.git_unavailable
        state?.removal?.state == "pendingApproval" -> R.string.git_review
        state?.removal?.state == "failed" -> R.string.git_failure
        else -> null
    }
    if (label != null) TextButton({ open = true }, enabled = enabled) { Text(stringResource(label), color = TalosColors.gold) }
    if (open) GitPanel(gateway, sessionId, enabled) { open = false }
}

private data class Repair(val path: String?, val recovery: GitRecovery? = null)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun GitPanel(gateway: Gateway, sessionId: String, enabled: Boolean, onDismiss: () -> Unit) = key(gateway, sessionId) {
    val scope = rememberCoroutineScope()
    var status by remember { mutableStateOf<GitWorktree?>(null) }
    var checkout by remember { mutableStateOf<GitCheckout?>(null) }
    var loading by remember { mutableStateOf(true) }
    var busy by remember { mutableStateOf(false) }
    var revision by remember { mutableIntStateOf(0) }
    var error by remember { mutableIntStateOf(0) }
    var paths by remember(status, enabled) { mutableStateOf<List<String>?>(null) }
    var repair by remember(status, enabled) { mutableStateOf<Repair?>(null) }
    var removing by remember(status, enabled) { mutableStateOf<GitRemoval?>(null) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(revision, busy, lifecycle) {
        if (busy) return@LaunchedEffect
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (isActive) {
                try {
                    status = gateway.worktree(sessionId)
                    checkout = try { gateway.sessionCheckout(sessionId) } catch (_: TalosException) { null }
                } catch (_: TalosException) {
                    error = R.string.workspace_error
                    status = null
                } finally {
                    loading = false
                }
                delay(if (status?.unavailable == true || status?.removal?.state == "approved") 5_000L else 30_000L)
            }
        }
    }
    fun execute(operation: suspend (GitWorktree) -> Unit) {
        val current = status ?: return
        if (!enabled || busy) return
        busy = true
        error = 0
        scope.launch {
            try {
                operation(current)
            } catch (_: TalosException) {
                error = R.string.workspace_unconfirmed
            } finally {
                busy = false
            }
        }
    }
    fun apply(request: Repair) = execute { current ->
        val latest = gateway.worktree(sessionId)
        if (!latest.unavailable || current.checkout != latest.checkout || current.nativeRecovery != latest.nativeRecovery) {
            status = latest
            error = R.string.workspace_error
            return@execute
        }
        try {
            status = gateway.repairWorktree(sessionId, request.path, request.recovery)
        } catch (e: TalosException) {
            // An uncertain transport outcome must never prompt a context reset.
            val expected = current.nativeRecovery
            if (e.code != "conflict" || expected == null || request.recovery != null) throw e
            val verified = gateway.worktree(sessionId)
            if (!verified.unavailable || verified.checkout != current.checkout || verified.nativeRecovery != expected) throw e
            repair = request.copy(recovery = expected)
        }
    }
    val canAct = enabled && !busy && !loading && error == 0
    ModalBottomSheet(onDismissRequest = onDismiss, containerColor = TalosColors.panel) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.git_worktree), Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                IconButton(onDismiss) { Icon(Icons.Default.Close, stringResource(R.string.attach_close)) }
            }
            if (loading || busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (error != 0) TextButton({ error = 0; loading = true; revision++ }) {
                Text(stringResource(error) + " " + stringResource(R.string.chat_retry))
            }
            status?.let { current ->
                val path = current.unavailablePath ?: current.checkout ?: checkout?.checkoutRoot
                if (path != null) SelectionContainer { Text(path) }
                else if (!loading) Text(stringResource(R.string.git_no_repo))
                checkout?.currentBranch?.let { Text(it, color = TalosColors.dim) }
                if (current.unavailablePath != null) {
                    Text(stringResource(R.string.git_unavailable), color = TalosColors.gold)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedButton({
                            execute { source -> paths = source.candidates(sessionId, gateway.worktree(sessionId, list = true)) }
                        }, enabled = canAct) { Text(stringResource(R.string.git_rebind)) }
                        OutlinedButton({ repair = Repair(null) }, enabled = canAct) { Text(stringResource(R.string.git_unbind)) }
                    }
                    paths?.let { entries ->
                        if (entries.isEmpty()) Text(stringResource(R.string.git_none))
                        entries.forEach { entry ->
                            TextButton({ repair = Repair(entry) }, enabled = canAct) { Text(entry) }
                        }
                    }
                }
                current.removal?.let { item ->
                    when (item.state) {
                        "pendingApproval" -> Button({ removing = item }, enabled = canAct) { Text(stringResource(R.string.git_review)) }
                        "approved" -> Text(stringResource(R.string.git_approved))
                        "failed" -> Text(stringResource(R.string.git_failure))
                    }
                }
            }
        }
    }
    if (canAct) {
        repair?.let { request ->
            val title = when {
                request.recovery != null -> R.string.git_fresh
                request.path == null -> R.string.git_unbind
                else -> R.string.git_rebind
            }
            val detail = if (request.recovery != null) stringResource(R.string.git_reset)
                else request.path ?: status?.unavailablePath.orEmpty()
            WorkspaceConfirm(stringResource(title), detail, { repair = null }) {
                repair = null
                paths = null
                apply(request)
            }
        }
        if (canAct) removing?.let { item ->
            fun decide(remove: Boolean) {
                removing = null
                execute { status = gateway.respondRemoval(sessionId, item, remove) }
            }
            AlertDialog(onDismissRequest = { removing = null }, title = { Text(stringResource(R.string.git_remove)) },
                text = {
                    Text("${item.checkout}\n${item.branch} (${item.head})\n" +
                        stringResource(R.string.git_merged, item.mergedInto, item.mergeCommit))
                },
                confirmButton = { TextButton({ decide(true) }) { Text(stringResource(R.string.git_remove_once)) } },
                dismissButton = {
                    TextButton({ decide(false) }) { Text(stringResource(R.string.git_reject)) }
                    TextButton({ removing = null }) { Text(stringResource(R.string.workspace_cancel)) }
                })
        }
    }
}

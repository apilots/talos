package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.Image
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.ui.TalosColors

@Composable
internal fun TeamLibrary(gateway: Gateway, member: TeamMember, close: () -> Unit) {
    val state = remember { WorkspaceActions() }
    var selected by remember { mutableStateOf<Attachment?>(null) }
    WorkersSheet(stringResource(R.string.team_library), close) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp)) {
            Text(member.name, style = MaterialTheme.typography.titleMedium)
            Text(stringResource(R.string.team_library_scope), color = TalosColors.muted,
                style = MaterialTheme.typography.bodySmall)
            WorkspaceList(state, member.id, Attachment::id, load = { cursor ->
                val page = gateway.agentFiles(member, cursor)
                WorkspacePage(page.files, page.nextCursor)
            }) { file ->
                WorkspaceRow(file.filename, file.mimeType, if (file.isImage) Icons.Default.Image else Icons.Default.Description) {
                    selected = file
                }
            }
        }
        selected?.let { file ->
            AttachmentDialog(file, listOf(file).filter { it.isImage }, { gateway.loadAttachment(it) },
                { gateway.attachment(it) }) { selected = null }
        }
    }
}

@Composable
internal fun TeamRoutines(gateway: Gateway, member: TeamMember, computer: String, close: () -> Unit) {
    val id = member.conversationSessionId ?: return
    val owner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var failed by remember { mutableStateOf(false) }
    var uncertain by remember { mutableStateOf(false) }
    var revision by remember { mutableIntStateOf(0) }
    var state by remember { mutableStateOf<ModeSnapshot?>(null) }
    LaunchedEffect(owner, busy, revision) {
        if (busy) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            failed = false
            try {
                if (!gateway.verifyPrimary(member, id)) throw TalosException(TalosException.Reason.FORBIDDEN)
                do {
                    state = gateway.modes(id)
                    if (state?.tasks.isNullOrEmpty()) break
                    delay(5000)
                } while (isActive)
            } catch (_: TalosException) {
                failed = true
            }
        }
    }
    val current = state
    if (failed || uncertain || current == null || current.tasks.isEmpty()) {
        WorkersSheet(stringResource(R.string.team_routines), close) {
            Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp)) {
                Text(member.name)
                when {
                    failed || uncertain -> TextButton(onClick = { uncertain = false; revision++ }) {
                        Text(stringResource(if (uncertain) R.string.team_action_failed else R.string.worker_retry))
                    }
                    current == null -> LinearProgressIndicator()
                    else -> Text(stringResource(R.string.team_no_work), color = TalosColors.muted)
                }
            }
        }
    } else {
        ModesPanel(current, busy, { task, action ->
            if (!busy && task.sessionId == id && task in current.tasks) {
                busy = true
                scope.launch {
                    try {
                        if (!gateway.verifyPrimary(member, id)) throw TalosException(TalosException.Reason.FORBIDDEN)
                        state = gateway.controlMode(task, action)
                    } catch (_: TalosException) {
                        uncertain = true
                    } finally {
                        busy = false
                    }
                }
            }
        }, close, computer)
    }
}

package love.talos.sessions

import android.text.format.DateUtils
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.SmartToy
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.ensureActive
import love.talos.sdk.*
import love.talos.ui.TalosColors

@Composable
fun SubagentIcon(modifier: Modifier = Modifier) {
    Icon(Icons.Filled.SmartToy, null, modifier)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun WorkersSheet(
    title: String, onDismiss: () -> Unit, back: (() -> Unit)? = null,
    modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit,
) {
    ModalBottomSheet(
        modifier = modifier,
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = TalosColors.panel,
    ) {
        Row(Modifier.padding(horizontal = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            if (back != null) IconButton(onClick = back) {
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowLeft, stringResource(R.string.chat_back))
            }
            Text(title, Modifier.weight(1f).padding(horizontal = 10.dp), fontWeight = FontWeight.SemiBold)
            IconButton(onClick = onDismiss) {
                Icon(Icons.Filled.Close, stringResource(R.string.worker_close))
            }
        }
        content()
        Spacer(Modifier.height(12.dp))
    }
}

private val SessionChild.title get() = path.removePrefix("/root/").replace("/", " / ").replace('_', ' ').ifBlank { id }

private val SessionChild.Status.label get() = when (this) {
    SessionChild.Status.RUNNING -> R.string.chat_running
    SessionChild.Status.WAITING -> R.string.worker_waiting
    SessionChild.Status.CANCELLING -> R.string.chat_stopping
    SessionChild.Status.COMPLETED -> R.string.worker_completed
    SessionChild.Status.FAILED -> R.string.worker_failed
    SessionChild.Status.INTERRUPTED -> R.string.worker_interrupted
}

@Composable
fun SubagentSheet(
    gateway: Gateway, children: List<SessionChild>?, failed: Boolean, provider: String,
    loadAttachment: suspend (Attachment) -> ByteArray, resolveAttachment: suspend (String) -> Attachment,
    onRetry: () -> Unit, onDismiss: () -> Unit,
) {
    var selected by remember(gateway) { mutableStateOf<String?>(null) }
    val child = children?.find { it.id == selected }
    WorkersSheet(child?.title ?: stringResource(R.string.worker_children), onDismiss,
        if (child == null) null else ({ selected = null })) {
        if (child != null) {
            key(gateway, child.id) {
                SubagentDetail(gateway, child, provider, loadAttachment, resolveAttachment)
            }
        } else {
            Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp)) {
                when {
                    failed -> TextButton(onClick = onRetry) { Text(stringResource(R.string.worker_retry)) }
                    children == null -> CircularProgressIndicator()
                    children.isEmpty() -> Text(stringResource(R.string.worker_empty), color = TalosColors.muted)
                }
                val groups = children.orEmpty().groupBy { it.status }
                LazyColumn {
                    for (status in SessionChild.Status.entries) {
                        val rows = groups[status] ?: continue
                        item { Text(stringResource(status.label), Modifier.padding(vertical = 8.dp),
                            color = TalosColors.muted, fontSize = 13.sp) }
                        items(rows, key = { it.id }) { row ->
                            SubagentRow(row) { selected = row.id }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SubagentRow(child: SessionChild, select: () -> Unit) {
    val colors = listOf(TalosColors.green, TalosColors.mint, TalosColors.blue, TalosColors.gold)
    val color = colors[child.id.hashCode().mod(colors.size)]
    Row(Modifier.fillMaxWidth().clickable(onClick = select).heightIn(min = 60.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        CompositionLocalProvider(LocalContentColor provides color) {
            SubagentIcon(Modifier.background(color.copy(alpha = .11f), RoundedCornerShape(12.dp)).padding(7.dp))
        }
        Column(Modifier.weight(1f)) {
            Text(child.title, fontWeight = FontWeight.Medium)
            Text(stringResource(child.status.label), color = TalosColors.muted, fontSize = 12.sp)
        }
        val time = DateUtils.getRelativeTimeSpanString(child.statusAt * 1000, System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS)
        Text(time.toString(), color = TalosColors.muted, fontSize = 12.sp)
        if (child.status == SessionChild.Status.RUNNING) {
            CircularProgressIndicator(Modifier.size(14.dp), color = TalosColors.blue, strokeWidth = 2.dp)
        }
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = TalosColors.muted)
    }
}

@Composable
private fun SubagentDetail(
    gateway: Gateway, child: SessionChild, provider: String,
    loadAttachment: suspend (Attachment) -> ByteArray, resolveAttachment: suspend (String) -> Attachment,
) {
    var snapshot by remember { mutableStateOf<Snapshot?>(null) }
    var retry by remember { mutableIntStateOf(0) }
    var failed by remember { mutableStateOf(false) }
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(owner, retry, child.status.active) {
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            failed = false
            try {
                do {
                    gateway.observe(child.id).collect { snapshot = it.preservingHistory(snapshot) }
                    // The roster may announce a child just before its active turn is published.
                    if (child.status.active) delay(5000)
                } while (child.status.active)
            } catch (_: TalosException) {
                failed = true
                snapshot = null
            }
        }
    }
    Text(stringResource(R.string.worker_readonly, stringResource(child.status.label)),
        Modifier.padding(horizontal = 20.dp), color = TalosColors.muted, fontSize = 13.sp)
    Box(Modifier.fillMaxWidth().fillMaxHeight(.8f), contentAlignment = Alignment.Center) {
        val current = snapshot
        when {
            failed -> TextButton(onClick = { retry++ }) { Text(stringResource(R.string.worker_retry)) }
            current == null -> CircularProgressIndicator()
            current.messages.isEmpty() && current.olderCursor == null ->
                Text(stringResource(R.string.chat_empty), color = TalosColors.muted)
            else -> WorkersTranscript(gateway, child.id, current, provider, loadAttachment, resolveAttachment,
                { snapshot }, { snapshot = it })
        }
    }
}

@Composable
internal fun WorkersTranscript(
    gateway: Gateway, session: String, snapshot: Snapshot, provider: String,
    load: suspend (Attachment) -> ByteArray, resolve: suspend (String) -> Attachment,
    latest: () -> Snapshot?, update: (Snapshot) -> Unit, team: TeamTranscript? = null,
    pendingText: String? = null, pendingFiles: List<Attachment> = emptyList(), replyProgress: Int? = null,
) {
    val cursor = snapshot.olderCursor
    var loading by remember(cursor) { mutableStateOf(false) }
    var failed by remember(cursor) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    fun older() {
        if (loading || cursor == null) return
        loading = true
        failed = false
        scope.launch {
            try {
                val page = gateway.olderHistory(session, cursor)
                ensureActive()
                val merged = latest()?.prependingHistory(page, cursor)
                if (merged != null) update(merged) else failed = true
            } catch (_: TalosException) {
                failed = true
            } finally {
                loading = false
            }
        }
    }
    Transcript(snapshot.messages, provider, pendingText, false, load, resolve,
        pendingFiles = pendingFiles, replyProgress = replyProgress,
        onOlder = if (cursor == null) null else ::older, loadingOlder = loading, olderFailed = failed, team = team)
}

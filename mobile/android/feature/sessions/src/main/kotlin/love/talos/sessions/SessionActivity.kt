package love.talos.sessions

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalDensity
import love.talos.ui.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.ui.TalosColors

internal enum class Panel { CHILDREN, SWARM, GOAL, LOOP, QUEUE }

internal class SessionActivity(val gateway: Gateway, val id: String, val side: Boolean = false) {
    var open by mutableStateOf<Panel?>(null)
    var modes by mutableStateOf<ModeSnapshot?>(null)
    var policy by mutableStateOf<FollowUpPolicy?>(null)
    var policyFailureTurn by mutableStateOf<String?>(null)
    var queue by mutableStateOf<List<QueuedInput>?>(null)
    var children by mutableStateOf<List<SessionChild>?>(null)
    val swarm = SwarmStore(gateway, id)
    var failures by mutableStateOf(emptySet<Panel>())
    var busy by mutableStateOf(false)
    var revision by mutableIntStateOf(0)
    var actionFailed by mutableStateOf(false)
    var queueAdvanced by mutableStateOf(false)

    fun select(panel: Panel?) {
        open = panel
        actionFailed = false
    }

    suspend fun load(panel: Panel, read: suspend () -> Unit) {
        try {
            read()
            failures -= panel
        } catch (e: CancellationException) {
            throw e
        } catch (_: TalosException) {
            failures += panel
        }
    }

    suspend fun refreshQueue(active: Boolean) {
        val version = revision
        try {
            val fresh = gateway.queuedInputs(id)
            currentCoroutineContext().ensureActive()
            // A poll started before an edit must not overwrite its readback.
            if (busy || version != revision) return
            // An idle session has no timeline stream to announce an automatic start.
            if (!active && !queue.isNullOrEmpty() && fresh != queue) queueAdvanced = true
            queue = fresh
            failures -= Panel.QUEUE
        } catch (_: TalosException) {
            currentCoroutineContext().ensureActive()
            if (!busy && version == revision) failures += Panel.QUEUE
        }
    }

    fun change(scope: CoroutineScope, refresh: () -> Unit, block: suspend () -> Unit) {
        if (busy) return
        busy = true
        actionFailed = false
        scope.launch {
            try {
                block()
                refresh()
            } catch (e: CancellationException) {
                throw e
            } catch (_: TalosException) {
                actionFailed = true
            } finally {
                busy = false
                revision++
            }
        }
    }
}

@Composable
internal fun SessionActivity.Observe(provider: String, version: Int, active: Boolean, enabled: Boolean) {
    if (!enabled) return
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(this, owner, version, active, provider, revision, swarm.refresh, open, busy) {
        if (!active) policy = null
        if (busy) return@LaunchedEffect
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            launch {
                while (isActive) {
                    refreshQueue(active)
                    delay(when {
                        !active && !queue.isNullOrEmpty() -> 2000L
                        active || open == Panel.QUEUE -> 4500L
                        else -> 20000L
                    })
                }
            }
            while (!side && isActive) {
                coroutineScope {
                    launch { load(Panel.GOAL) { modes = gateway.modes(id) } }
                    launch { load(Panel.CHILDREN) { children = gateway.subagents(id) } }
                    launch { swarm.load() }
                    if (active) launch {
                        policy = try { gateway.followUpPolicy(provider) } catch (_: TalosException) { null }
                    }
                }
                delay(if (active || open != null || swarm.tasks.any { it.status.isLive } ||
                    children.orEmpty().any { it.status.active }) 4500L else 20000L)
            }
        }
    }
}

@Composable
internal fun SessionActivity.ActivityBar(
    computer: String, provider: String, snapshot: Snapshot?, ready: Boolean, onRefresh: () -> Unit,
    loadAttachment: suspend (Attachment) -> ByteArray, resolveAttachment: suspend (String) -> Attachment,
    sides: SideControls? = null,
) {
    val scope = rememberCoroutineScope()
    val active = snapshot?.activeTurnId
    val tasks = modes?.tasks.orEmpty()
    val count = children.orEmpty().count { it.status.active }
    val loops = tasks.count { it.mode == Mode.LOOP }
    val goal = tasks.firstOrNull { it.mode == Mode.GOAL }
    val pending = queue.orEmpty().size
    val close = { select(null) }
    val panel = open
    LaunchedEffect(queueAdvanced, ready, busy) {
        if (queueAdvanced && !busy && ready) {
            queueAdvanced = false
            if (snapshot != null && active == null) onRefresh()
        }
    }
    LaunchedEffect(pending, panel) {
        if (pending == 0 && panel == Panel.QUEUE) close()
    }
    if (!sides?.rows.isNullOrEmpty() || count > 0 || loops > 0 || goal != null || pending > 0 || swarm.tasks.any { it.status.isLive }) {
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(7.dp)) {
            @Composable
            fun pill(panel: Panel, title: String) {
                val selected = open == panel
                Surface(onClick = { select(panel) }, shape = CircleShape,
                    color = if (selected) TalosColors.ink else TalosColors.light,
                    contentColor = if (selected) TalosColors.base else TalosColors.ink) {
                    Row(Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        ActivityIcon(panel, Modifier.size(17.dp))
                        Text(title, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1)
                    }
                }
            }
            if (sides != null && sides.rows.isNotEmpty()) SidePill(sides)
            if (pending > 0) {
                val density = LocalDensity.current
                var top by remember { mutableIntStateOf(0) }
                Box(Modifier.onGloballyPositioned { top = it.positionInWindow().y.toInt() }) {
                    pill(Panel.QUEUE, stringResource(R.string.chat_queued, pending))
                    if (panel == Panel.QUEUE && top > 0) {
                        val canChange = ready && snapshot != null && !snapshot.cancelling && panel !in failures
                        val idle = snapshot != null && active == null && !snapshot.waitingForInput && snapshot.pendingAction == null
                        val steer = active?.takeIf {
                            policy?.supportsSteering == true && !snapshot.compacting && !snapshot.waitingForInput && snapshot.pendingAction == null
                        }
                        QueuePanel(queue.orEmpty(), canChange, busy, idle, steer,
                            if (actionFailed || panel in failures) stringResource(R.string.activity_failed) else null, close,
                            maxHeight = with(density) { top.toDp() - WindowInsets.statusBars.getTop(density).toDp() - 14.dp },
                        ) { item, action ->
                            if (canChange && item in queue.orEmpty()) change(scope, {}) {
                                try {
                                    gateway.changeQueuedInput(id, item, action)
                                    queue = gateway.queuedInputs(id)
                                    if (queue.isNullOrEmpty()) close()
                                } finally {
                                    // Keep the live transcript attached. Only Start creates a new turn.
                                    currentCoroutineContext().ensureActive()
                                    if (action == QueueAction.Start) onRefresh()
                                }
                            }
                        }
                    }
                }
            }
            if (count > 0) pill(Panel.CHILDREN, stringResource(R.string.chat_children) + " · " + count)
            if (swarm.tasks.any { it.status.isLive }) pill(Panel.SWARM, "Swarm")
            if (goal != null) pill(Panel.GOAL, stringResource(if (goal.paused) R.string.goal_paused else R.string.goal_active))
            if (loops > 0) pill(Panel.LOOP, if (loops == 1) stringResource(R.string.loop_scheduled) else stringResource(R.string.loop_count, loops))
        }
    }
    when (panel) {
        Panel.QUEUE -> Unit
        Panel.GOAL, Panel.LOOP -> {
            val mode = if (panel == Panel.GOAL) Mode.GOAL else Mode.LOOP
            val filtered = tasks.filter { it.mode == mode }
            LaunchedEffect(filtered) { if (filtered.isEmpty()) close() }
            modes?.let {
                ModesPanel(it.copy(tasks = filtered), busy || !ready || Panel.GOAL in failures, { task, action ->
                    change(scope, onRefresh) { modes = gateway.controlMode(task, action) }
                }, close, computer)
            }
            if (actionFailed || Panel.GOAL in failures) {
                AlertDialog(onDismissRequest = close, text = { Text(stringResource(R.string.activity_failed)) },
                    confirmButton = { TextButton(onClick = { actionFailed = false; failures -= Panel.GOAL; revision++ }) {
                        Text(stringResource(R.string.chat_retry))
                    } })
            }
        }
        Panel.CHILDREN -> SubagentSheet(gateway, children, panel in failures, provider, loadAttachment,
            resolveAttachment, { revision++ }, close)
        Panel.SWARM -> SwarmSheet(swarm, close)
        null -> Unit
    }
}

@Composable
internal fun ActivityIcon(panel: Panel, modifier: Modifier) {
    if (panel == Panel.CHILDREN) SubagentIcon(modifier)
    else Icon(when (panel) {
        Panel.SWARM -> Icons.Default.Hub
        Panel.GOAL -> Icons.Default.TrackChanges
        Panel.LOOP -> Icons.Default.Repeat
        else -> Icons.Default.Queue
    }, null, modifier)
}

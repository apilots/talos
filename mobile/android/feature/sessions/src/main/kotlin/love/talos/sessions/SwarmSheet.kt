@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package love.talos.sessions

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import love.talos.sdk.*
import love.talos.ui.TalosColors

private val SessionSwarm.Status.label get() = when (this) {
    SessionSwarm.Status.PENDING -> R.string.worker_pending
    SessionSwarm.Status.ACTIVE -> R.string.worker_active
    SessionSwarm.Status.CANCELLING -> R.string.worker_cancelling
    SessionSwarm.Status.CANCELLED -> R.string.worker_cancelled
    SessionSwarm.Status.COMPLETED -> R.string.worker_completed
    SessionSwarm.Status.FAILED -> R.string.worker_failed
}

private val SessionSwarm.Role.label get() = when (this) {
    SessionSwarm.Role.WORKER -> R.string.worker_worker
    SessionSwarm.Role.VERIFIER -> R.string.worker_verifier
    SessionSwarm.Role.INTEGRATOR -> R.string.worker_integrator
}

private val SessionSwarm.State.label get() = when (this) {
    SessionSwarm.State.PENDING -> R.string.worker_queued
    SessionSwarm.State.RUNNING -> R.string.worker_active
    SessionSwarm.State.COMPLETED -> R.string.worker_completed
    SessionSwarm.State.FAILED -> R.string.worker_failed
}

private enum class SwarmPage(val title: Int) {
    SUMMARY(R.string.worker_swarm), EDIT(R.string.worker_edit), BOARD(R.string.worker_board)
}

@Composable
fun SwarmSheet(store: SwarmStore, onDismiss: () -> Unit) {
    val scope = rememberCoroutineScope()
    var selected by remember(store) { mutableStateOf<String?>(null) }
    val task = store.selected(selected)
    var page by remember(store, task?.taskId, task?.revision, task?.status) { mutableStateOf(SwarmPage.SUMMARY) }
    val submit: (SwarmAction) -> Unit = { action ->
        if (task != null) {
            selected = task.taskId
            page = SwarmPage.SUMMARY
            scope.launch { store.decide(task, action) }
        }
    }
    WorkersSheet(stringResource(page.title), onDismiss,
        if (page == SwarmPage.SUMMARY) null else ({ page = SwarmPage.SUMMARY })) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            when {
                store.submitting -> LinearProgressIndicator(Modifier.fillMaxWidth())
                store.stale -> TextButton(onClick = { scope.launch { store.load() } }) {
                    Text(stringResource(R.string.worker_retry))
                }
                store.failure != null && store.failure == task?.taskId ->
                    Text(stringResource(R.string.worker_unconfirmed), color = TalosColors.gold)
            }
            if (task == null) {
                if (!store.stale) {
                    if (store.loaded) Text(stringResource(R.string.worker_no_tasks), color = TalosColors.muted)
                    else CircularProgressIndicator()
                }
            } else {
                val enabled = !store.stale && !store.submitting
                when (page) {
                    SwarmPage.EDIT -> SwarmEditor(task.plan, enabled) { submit(SwarmAction.Edit(it)) }
                    SwarmPage.BOARD -> SwarmPosts(store, task)
                    SwarmPage.SUMMARY -> {
                        if (store.tasks.size > 1) TaskSelector(store.tasks) { selected = it }
                        key(task.taskId) {
                            SwarmSummary(task, enabled, { page = SwarmPage.EDIT }, { page = SwarmPage.BOARD }, submit)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun TaskSelector(tasks: List<SessionSwarm>, select: (String) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        TextButton(onClick = { expanded = true }) {
            Text(stringResource(R.string.worker_switch), color = TalosColors.blue)
            Icon(Icons.Filled.KeyboardArrowDown, null)
        }
        DropdownMenu(expanded, onDismissRequest = { expanded = false }) {
            tasks.forEach { task ->
                DropdownMenuItem(text = { Text("${task.objective} · ${stringResource(task.status.label)}") },
                    onClick = { select(task.taskId); expanded = false })
            }
        }
    }
}

private const val COST_WARNING = "Each member runs a separate Turn using the source Session's provider and workspace. " +
    "Members run one at a time and may incur model and tool costs."

@Composable
private fun SwarmSummary(
    task: SessionSwarm, enabled: Boolean, edit: () -> Unit, board: () -> Unit, submit: (SwarmAction) -> Unit,
) {
    LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        item { Text(task.objective, fontWeight = FontWeight.Medium) }
        item {
            Row {
                Text(stringResource(task.status.label), Modifier.weight(1f), color = TalosColors.blue)
                if (task.progress.isNotEmpty()) {
                    val done = task.progress.count { it.state == SessionSwarm.State.COMPLETED }
                    Text("$done / ${task.plan.members.size}", color = TalosColors.muted)
                }
            }
        }
        if (task.status == SessionSwarm.Status.PENDING) {
            item {
                val warning = task.plan.costWarning
                Text(if (warning == COST_WARNING) stringResource(R.string.worker_cost) else warning, color = TalosColors.gold)
            }
            item {
                FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    Button(onClick = { submit(SwarmAction.Confirm) }, enabled = enabled,
                        colors = ButtonDefaults.buttonColors(containerColor = TalosColors.blue)) {
                        Text(stringResource(R.string.worker_confirm))
                    }
                    TextButton(onClick = edit, enabled = enabled) { Text(stringResource(R.string.worker_edit)) }
                    TextButton(onClick = { submit(SwarmAction.Cancel) }, enabled = enabled,
                        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
                        Text(stringResource(R.string.worker_cancel))
                    }
                }
            }
        }
        if (task.status.isLive && task.status != SessionSwarm.Status.PENDING) item {
            TextButton(onClick = { submit(SwarmAction.Cancel) }, enabled = enabled,
                colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
                Text(stringResource(if (task.status == SessionSwarm.Status.CANCELLING)
                    R.string.worker_retry_cancel else R.string.worker_cancel))
            }
        }
        if (task.latestSeq > 0) item {
            TextButton(onClick = board, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.worker_board), Modifier.weight(1f), color = TalosColors.blue)
                Text(task.latestSeq.toString())
            }
        }
        items(task.plan.members, key = { it.memberId }) { member ->
            val state = task.progress.find { it.memberId == member.memberId }?.state
            Disclosure(member.responsibility) {
                Text(member.name, Modifier.weight(1f), fontWeight = FontWeight.Medium)
                Text(stringResource(member.role.label), color = TalosColors.muted, fontSize = 13.sp)
                if (state != null) Text(stringResource(state.label), fontSize = 13.sp, color = when (state) {
                    SessionSwarm.State.COMPLETED -> TalosColors.mint
                    SessionSwarm.State.RUNNING -> TalosColors.blue
                    else -> TalosColors.dim
                })
            }
        }
        if (task.plan.successCriteria.isNotEmpty()) item {
            Disclosure(task.plan.successCriteria.joinToString("\n")) {
                Text(stringResource(R.string.worker_criteria), Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun Disclosure(body: String, title: @Composable RowScope.() -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    HorizontalDivider(color = TalosColors.line)
    Row(Modifier.fillMaxWidth().clickable { expanded = !expanded }.heightIn(min = 48.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        title()
        Icon(if (expanded) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown, null)
    }
    if (expanded) Text(body, color = TalosColors.dim)
}

@Composable
private fun SwarmEditor(source: SessionSwarm.Plan, enabled: Boolean, save: (SessionSwarm.Plan) -> Unit) {
    var plan by remember(source) { mutableStateOf(source) }
    LazyColumn(Modifier.imePadding(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        items(plan.members.size) { index ->
            val member = plan.members[index]
            OutlinedTextField(member.responsibility, { text ->
                plan = plan.copy(members = plan.members.toMutableList().apply {
                    this[index] = member.copy(responsibility = text)
                })
            }, Modifier.fillMaxWidth(), label = { Text(member.name) })
        }
        items(plan.successCriteria.size) { index ->
            OutlinedTextField(plan.successCriteria[index], { text ->
                plan = plan.copy(successCriteria = plan.successCriteria.toMutableList().apply { this[index] = text })
            }, Modifier.fillMaxWidth(), label = { Text(stringResource(R.string.worker_criteria)) })
        }
        item {
            if (!plan.hasValidText) Text(stringResource(R.string.worker_invalid), color = TalosColors.gold)
            Button(onClick = { save(plan) }, enabled = enabled && plan != source && plan.hasValidText) {
                Text(stringResource(R.string.worker_save))
            }
        }
    }
}

@Composable
private fun SwarmPosts(store: SwarmStore, task: SessionSwarm) {
    var posts by remember { mutableStateOf(emptyList<SwarmBoard.Post>()) }
    var more by remember { mutableStateOf(false) }
    var failed by remember { mutableStateOf(false) }
    var loading by remember { mutableStateOf(true) }
    var revision by remember { mutableIntStateOf(0) }
    LaunchedEffect(task.latestSeq, revision) {
        loading = true
        val last = posts.lastOrNull()?.seq
        val before = if (last == task.latestSeq) posts.first().seq else null
        try {
            val page = store.gateway.swarmBoard(store.sessionId, task.taskId, before)
            ensureActive()
            when {
                before != null -> {
                    posts = page.posts + posts
                    more = page.hasMore
                }
                last != null && page.posts.any { it.seq == last } ->
                    posts += page.posts.filter { it.seq > last }
                else -> {
                    posts = page.posts
                    more = page.hasMore
                }
            }
            failed = false
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            failed = true
        }
        loading = false
    }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(9.dp)) {
        item {
            if (loading) CircularProgressIndicator()
            else if (failed || more) TextButton(onClick = { revision++ }) {
                Text(stringResource(if (failed) R.string.chat_retry else R.string.worker_earlier))
            }
        }
        items(posts, key = { it.seq }) { post ->
            val sender = task.plan.members.find {
                post.sender == it.memberId || post.sender == "member/${it.memberId}"
            }?.name ?: post.sender
            HorizontalDivider(color = TalosColors.line)
            Text(sender, Modifier.padding(vertical = 6.dp), color = TalosColors.mint, fontSize = 13.sp)
            AssistantMarkdown(post.body)
        }
    }
}

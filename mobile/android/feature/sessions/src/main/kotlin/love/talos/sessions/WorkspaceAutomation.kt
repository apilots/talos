package love.talos.sessions

import android.text.format.DateUtils
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.TrackChanges
import androidx.compose.material.icons.filled.Repeat
import androidx.compose.material.icons.filled.Schedule
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import love.talos.ui.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import love.talos.sdk.*
import love.talos.ui.TalosColors
import java.util.concurrent.TimeUnit

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun WorkspaceAutomation(
    gateway: Gateway, computer: String, state: WorkspaceActions, onOpen: (SessionSummary) -> Unit,
) {
    var tab by remember { mutableIntStateOf(0) }
    WorkspaceTabs(listOf(R.string.workspace_active, R.string.workspace_ended, R.string.workspace_builtin),
        tab, !state.busy) { tab = it; state.notice = 0 }
    if (tab == 2) {
        WorkspaceJobs(gateway, computer, state)
        return
    }
    val scope = rememberCoroutineScope()
    val ended = tab == 1
    var selected by remember(tab) { mutableStateOf<WorkspaceTask?>(null) }
    var stopping by remember(tab) { mutableStateOf<ModeTask?>(null) }
    fun open(task: ModeTask) {
        selected = null
        state.run(scope, mutation = false) { onOpen(gateway.workspaceSession(task.sessionId)) }
    }
    fun submit(task: ModeTask, action: ModeAction) {
        selected = null
        stopping = null
        state.run(scope) {
            val result = gateway.controlMode(task, action)
            if (result.pendingSettlement) state.notice = R.string.modes_wait
        }
    }
    val heading = stringResource(R.string.workspace_session_tasks)
    WorkspaceList(state, ended, { item: WorkspaceTask -> Triple(item.task.sessionId, item.task.mode, item.task.id) },
        poll = !ended, group = { heading }, emptyLabel = R.string.workspace_no_tasks, onLoaded = { tasks ->
            if (tasks.none { it == selected }) selected = null
            if (tasks.none { it.task == stopping }) stopping = null
        }, load = { gateway.workspaceTasks(ended, it) }) { record ->
        val task = record.task
        val label = when (record.status) {
            "paused" -> R.string.goal_paused
            "cleared" -> R.string.workspace_cleared
            "complete" -> R.string.workspace_done
            "stopped" -> R.string.workspace_stopped
            else -> if (task.mode == Mode.GOAL) R.string.goal_active else R.string.loop_scheduled
        }
        val subtitle = if (task.mode == Mode.GOAL) stringResource(label) else {
            val interval = when (val minutes = task.intervalMinutes) {
                null -> stringResource(R.string.loop_model)
                1L -> stringResource(R.string.loop_minute)
                else -> stringResource(R.string.loop_interval, minutes)
            }
            val due = task.nextDueAt?.let { " · " + jobTime(it) }.orEmpty()
            stringResource(label) + " · " + interval + due
        }
        WorkspaceRow(task.text, subtitle, if (task.mode == Mode.GOAL) Icons.Default.TrackChanges else Icons.Default.Repeat) {
            selected = record
        }
        FlowRow(Modifier.padding(start = 24.dp)) {
            TextButton({ open(task) }, enabled = !state.busy) { Text(stringResource(R.string.workspace_source)) }
            if (!ended) {
                val toggle = task.toggle
                TextButton({
                    if (toggle == null) stopping = task else submit(task, toggle)
                }, enabled = !state.busy) {
                    Text(stringResource(when (toggle) {
                        ModeAction.PAUSE -> R.string.goal_pause
                        ModeAction.RESUME -> R.string.goal_resume
                        else -> R.string.loop_stop
                    }))
                }
            }
        }
        HorizontalDivider(color = TalosColors.line)
    }
    stopping?.let { task ->
        WorkspaceConfirm(stringResource(R.string.loop_confirm), task.text + "\n" + stringResource(R.string.loop_warning),
            { stopping = null }) { submit(task, task.cancellation) }
    }
    selected?.let { record ->
        val task = record.task
        ModesPanel(ModeSnapshot(task.sessionId, listOf(task)), state.busy, ::submit,
            { selected = null }, computer, readOnly = ended, endedStatus = record.status, onSource = { open(task) })
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun WorkspaceJobs(gateway: WorkspaceGateway, computer: String, state: WorkspaceActions) {
    val scope = rememberCoroutineScope()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var request by remember { mutableStateOf<Pair<WorkspaceJob, String>?>(null) }
    var jobs by remember { mutableStateOf(emptyList<WorkspaceJob>()) }
    var loading by remember { mutableStateOf(true) }
    var error by remember { mutableIntStateOf(0) }
    LaunchedEffect(lifecycle, state.revision) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            request = null
            loading = true
            error = 0
            try {
                jobs = gateway.workspaceJobs()
            } catch (failure: TalosException) {
                jobs = emptyList()
                error = workspaceFailure(failure)
            } finally {
                loading = false
            }
        }
    }
    if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
    if (error != 0) TextButton({ state.refresh() }) {
        Text(stringResource(error) + " " + stringResource(R.string.chat_retry))
    }
    if (jobs.isEmpty() && !loading && error == 0) Text(stringResource(R.string.workspace_no_tasks))
    if (jobs.isNotEmpty()) Text(stringResource(R.string.workspace_maintenance),
        Modifier.padding(top = 12.dp), style = MaterialTheme.typography.labelMedium, color = TalosColors.muted)
    LazyColumn(Modifier.fillMaxWidth(), contentPadding = PaddingValues(bottom = 20.dp)) {
        items(jobs) { job ->
            Column(Modifier.fillMaxWidth().padding(vertical = 14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    Icon(Icons.Default.Schedule, null, tint = TalosColors.blue)
                    Column(Modifier.weight(1f)) {
                        Text(jobTitle(job), style = MaterialTheme.typography.titleMedium)
                        Text(job.schedule + " · " + job.timezone, color = TalosColors.muted, style = MaterialTheme.typography.bodySmall)
                    }
                }
                Text(stringResource(when {
                    job.running -> R.string.workspace_running
                    job.paused -> R.string.workspace_paused
                    else -> R.string.workspace_scheduled
                }), color = if (job.paused) TalosColors.dim else TalosColors.green)
                job.nextDueAt?.let { Text(stringResource(R.string.loop_next, jobTime(it))) }
                job.lastFinishedAt?.let {
                    val outcome = when (job.succeeded) {
                        true -> " · " + stringResource(R.string.workspace_success)
                        false -> " · " + stringResource(R.string.workspace_failure)
                        null -> ""
                    }
                    Text(stringResource(R.string.workspace_last, jobTime(it)) + outcome)
                }
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    for (action in job.actions) {
                        OutlinedButton({ request = job to action }, enabled = !state.busy && !loading) {
                            Text(stringResource(jobLabel(action)))
                        }
                    }
                }
            }
            HorizontalDivider(color = TalosColors.line)
        }
    }
    request?.let { (job, action) ->
        WorkspaceConfirm(stringResource(jobLabel(action)), "$computer · " + jobTitle(job), { request = null }) {
            request = null
            if (!loading && job in jobs && action in job.actions) state.run(scope, mutation = false) {
                try {
                    val updated = gateway.controlJob(job, action)
                    jobs = jobs.map { if (it == job) updated else it }
                } catch (failure: TalosException) {
                    jobs = emptyList()
                    error = workspaceFailure(failure, mutation = true)
                }
            }
        }
    }
}

@Composable
private fun jobTitle(job: WorkspaceJob) = when (job.id) {
    "profileUsageRetention" -> stringResource(R.string.workspace_retention)
    "dreamMemoryMaintenance" -> stringResource(R.string.workspace_dream)
    else -> job.name
}

private fun jobLabel(action: String) = when (action) {
    "pause" -> R.string.goal_pause
    "resume" -> R.string.goal_resume
    else -> R.string.workspace_run
}

@Composable
private fun jobTime(seconds: Long) = DateUtils.formatDateTime(LocalContext.current, TimeUnit.SECONDS.toMillis(seconds),
    DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME)

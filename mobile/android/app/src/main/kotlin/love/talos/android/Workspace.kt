package love.talos.android

import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import love.talos.account.AccountComputer
import love.talos.home.*
import love.talos.sdk.*
import love.talos.storage.Vault

internal data class Recent(
    val rows: List<SessionSummary> = emptyList(),
    val loading: Boolean = false,
    val failed: Boolean = false,
    val cursor: String? = null,
)

/** One verified actor and one immutable Gateway. Changing computer discards this scope. */
internal class Workspace(
    parent: CoroutineScope,
    private val gateway: Gateway,
    private val vault: Vault,
    private val user: String,
    val computer: AccountComputer,
    private val expired: () -> Unit,
) : ProjectActions {
    private val scope = CoroutineScope(parent.coroutineContext + SupervisorJob(parent.coroutineContext.job))
    private val recent = MutableStateFlow(Recent())
    val list = recent.asStateFlow()
    private val selected = MutableStateFlow<Conversation?>(null)
    val chat = selected.asStateFlow()
    private var active = true
    private var page: Job? = null

    private val projectState = MutableStateFlow(ProjectState())
    val projects = projectState.asStateFlow()
    private var projectJob: Job? = null

    init { refresh() }

    fun refresh() {
        if (!active || selected.value != null || projectState.value.editor?.saving == true) return
        val opened = projectState.value.opened
        if (!projectState.value.catalog || opened != null) fetch(null)
        projectJob?.cancel()
        projectState.update { it.copy(loading = true, failed = false) }
        projectJob = scope.launch {
            try {
                val rows = gateway.projects().sortedByDescending { it.sessionCount }
                val latest = opened?.let { current -> rows.find { it.id == current.id } }
                // The cached project status can outlive a moved or deleted directory.
                val verified = when {
                    opened == null -> null
                    latest == null -> opened.copy(available = false)
                    !latest.available -> latest
                    else -> {
                        val available = try {
                            gateway.directory(latest.directory).path == latest.directory
                        } catch (error: TalosException) {
                            if (error.reason != TalosException.Reason.FORBIDDEN) throw error
                            false
                        }
                        latest.copy(available = available)
                    }
                }
                ensureActive()
                projectState.update { state ->
                    val editor = state.editor?.takeIf { it.original == null || it.original in rows }
                    state.copy(rows = rows, opened = verified, loading = false, editor = editor)
                }
            } catch (error: TalosException) {
                ensureActive()
                if (error.reason == TalosException.Reason.UNAUTHORIZED) expired()
                else projectState.update {
                    it.copy(loading = false, failed = true, opened = opened?.copy(available = false))
                }
            }
        }
    }

    override fun showProjects() {
        if (!active || selected.value != null || projectState.value.opened != null) return
        projectState.update { it.copy(catalog = true) }
        page?.cancel()
        refresh()
    }

    override fun openProject(project: SessionProject) {
        if (!active || selected.value != null || project !in projectState.value.rows) return
        recent.value = Recent()
        projectState.update { it.copy(opened = project) }
        refresh()
    }

    override fun leaveProject() {
        if (projectState.value.editor != null) return cancelEdit()
        if (projectState.value.opened != null) {
            recent.value = Recent()
            projectState.update { it.copy(opened = null) }
        } else projectState.update { it.copy(catalog = false) }
        refresh()
    }

    override fun editProject(project: SessionProject?) {
        val state = projects.value
        if (!active || !state.canEdit || !state.catalog || state.opened != null) return
        if (project != null && (!project.available || project !in state.rows)) return
        projectState.update { it.copy(editor = ProjectEdit(project)) }
    }

    override fun cancelEdit() {
        if (projects.value.editor?.saving == true) return
        projectState.update { it.copy(editor = null) }
    }

    override suspend fun browse(path: String?): ProjectDirectory? {
        if (!active || projects.value.editor == null) return null
        return try {
            gateway.directory(path)
        } catch (error: TalosException) {
            if (active && error.reason == TalosException.Reason.UNAUTHORIZED) expired()
            null
        }
    }

    override fun saveProject(name: String, path: String) {
        val state = projects.value
        val edit = state.editor ?: return
        val project = edit.original
        if (!active || !state.canEdit || (project != null && project !in state.rows)) return
        val title = name.trim()
        if (project == null && path.isBlank() || project != null && (title.isEmpty() || title == project.name)) return
        projectState.value = state.copy(editor = edit.copy(saving = true, error = null))
        projectJob = scope.launch {
            var writing = false
            try {
                val saved = if (project != null) {
                    writing = true
                    gateway.renameProject(project.id, title)
                } else {
                    val canonical = gateway.directory(path.trim()).path
                    ensureActive()
                    if (state.rows.any { it.directory == canonical }) {
                        projectState.value = state.copy(editor = edit.copy(error = ProjectError.DUPLICATE))
                        return@launch
                    }
                    val leaf = canonical.split('/', '\\').lastOrNull { it.isNotBlank() } ?: "project"
                    writing = true
                    gateway.createProject(title.ifEmpty { leaf }, canonical)
                }
                ensureActive()
                val rows = listOf(saved) + state.rows.filterNot { it.id == saved.id }
                projectState.value = state.copy(rows = rows.sortedByDescending { it.sessionCount }, editor = null)
            } catch (error: TalosException) {
                ensureActive()
                val issue = if (writing) ProjectError.UNCONFIRMED else ProjectError.DIRECTORY
                if (error.reason == TalosException.Reason.UNAUTHORIZED) expired()
                else projectState.value = state.copy(failed = writing, editor = edit.copy(error = issue))
            }
        }
    }

    fun more() {
        if (!recent.value.loading) recent.value.cursor?.let(::fetch)
    }

    private fun fetch(cursor: String?) {
        if (!active) return
        page?.cancel()
        recent.update { it.copy(loading = true, failed = false) }
        page = scope.launch {
            try {
                val project = projects.value.opened
                val result = if (project == null) gateway.allRecent(cursor) else gateway.projectSessions(project.id, cursor)
                ensureActive()
                val prior = if (cursor == null) emptyList() else recent.value.rows
                recent.value = Recent((prior + result.sessions).distinctBy { it.id }, cursor = result.nextCursor)
            } catch (e: TalosException) {
                ensureActive()
                if (e.reason == TalosException.Reason.UNAUTHORIZED) expired()
                else recent.update { it.copy(loading = false, failed = true) }
            }
        }
    }

    fun open(row: SessionSummary? = null) {
        if (!active || selected.value != null || row != null && row !in recent.value.rows) return
        val state = projects.value
        val opened = state.opened
        if (state.catalog && opened == null) return
        if (row == null && opened != null && (!state.canEdit || !opened.available)) return
        if (row != null && opened != null && row.projectId != opened.id) return
        val project = opened ?: row?.projectId?.let { id ->
            state.rows.find { it.id == id } ?: SessionProject(id, "", "", 0, false)
        }
        page?.cancel()
        projectJob?.cancel()
        selected.value = Conversation(scope, gateway, vault, user, computer.id, row, project = project, expired = expired)
    }

    fun back() {
        selected.value?.close()
        selected.value = null
        refresh()
    }

    fun visible(active: Boolean) {
        this.active = active
        val detail = selected.value
        if (detail != null) detail.visible(active)
        else if (active) refresh() else {
            page?.cancel()
            projectJob?.cancel()
            val edit = projects.value.editor
            if (edit?.saving == true) {
                projectState.update { it.copy(failed = true, editor = edit.copy(saving = false, error = ProjectError.UNCONFIRMED)) }
            }
        }
    }

    fun close() {
        active = false
        scope.cancel()
    }
}

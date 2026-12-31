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
    val gateway: Gateway,
    private val vault: Vault,
    private val user: String,
    val computer: AccountComputer,
    private val draftScope: CoroutineScope = parent,
    private val expired: () -> Unit,
) : ProjectActions {
    private val scope = CoroutineScope(parent.coroutineContext + SupervisorJob(parent.coroutineContext.job))
    val teamDrafts = love.talos.sessions.TeamDrafts(vault, user, computer.id, scope)
    private val recent = MutableStateFlow(Recent())
    val list = recent.asStateFlow()
    private val selected = MutableStateFlow<Conversation?>(null)
    val chat = selected.asStateFlow()
    private var active = true
    private var page: Job? = null
    private val cursors = mutableSetOf<String>()
    private val peers = mutableMapOf<String, Workspace>()

    suspend fun peer(entry: AccountComputer): Workspace {
        if (!active || !entry.available) throw TalosException(TalosException.Reason.UNAVAILABLE)
        if (entry.id == computer.id) return this
        val target = try {
            gateway.preferencesFor(Computer(entry.id, entry.name, true))
        } catch (error: TalosException) {
            currentCoroutineContext().ensureActive()
            if (active && error.reason == TalosException.Reason.UNAUTHORIZED) expired()
            throw error
        }
        currentCoroutineContext().ensureActive()
        scope.ensureActive()
        if (!active || target.preferencesNodeId != entry.id) throw TalosException(TalosException.Reason.FORBIDDEN)
        return peers.getOrPut(entry.id) { Workspace(scope, target, vault, user, entry, draftScope, expired) }
    }

    fun retainPeers(online: Set<String>) {
        for (id in peers.keys - online) peers.remove(id)?.close()
    }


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

    override fun searchAllChats() {
        val state = projects.value
        if (!active || selected.value != null || state.opened == null || state.editor != null) return
        projectState.value = state.copy(searching = true)
        recent.value = Recent()
        refresh()
    }

    override fun showProjects() {
        if (!active || selected.value != null || projectState.value.editor != null) return
        projectState.update { it.copy(catalog = true, opened = null, searching = false) }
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
        if (projectState.value.searching) {
            recent.value = Recent()
            projectState.update { it.copy(searching = false) }
        } else if (projectState.value.opened != null) {
            recent.value = Recent()
            projectState.update { it.copy(opened = null) }
        } else projectState.update { it.copy(catalog = false) }
        refresh()
    }

    override fun editProject(project: SessionProject?) {
        val state = projects.value
        if (!active || !state.canEdit || state.searching || state.editor != null) return
        if (state.opened != null) {
            if (state.opened != project) return
        } else if (!state.catalog) return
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
                projectState.value = state.copy(rows = rows.sortedByDescending { it.sessionCount }, editor = null,
                    opened = if (state.opened?.id == saved.id) saved else state.opened)
            } catch (error: TalosException) {
                ensureActive()
                val issue = if (writing) ProjectError.UNCONFIRMED else ProjectError.DIRECTORY
                if (error.reason == TalosException.Reason.UNAUTHORIZED) expired()
                else projectState.value = state.copy(failed = writing, editor = edit.copy(error = issue))
            }
        }
    }

    suspend fun containsMessage(id: String, term: String): Boolean {
        try {
            var page = gateway.snapshot(id)
            val generation = page.historyGeneration
            val seen = mutableSetOf<String>()
            while (true) {
                currentCoroutineContext().ensureActive()
                if (page.messages.any { !it.isNotice && it.text.contains(term, ignoreCase = true) }) return true
                val cursor = page.olderCursor ?: return false
                if (cursor.isBlank() || !seen.add(cursor)) throw TalosException(TalosException.Reason.INVALID_RESPONSE)
                page = gateway.olderHistory(id, cursor)
                if (page.historyGeneration != generation) throw TalosException(TalosException.Reason.INVALID_RESPONSE)
            }
        } catch (error: TalosException) {
            currentCoroutineContext().ensureActive()
            if (error.reason == TalosException.Reason.UNAUTHORIZED) expired()
            throw error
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
                val project = projects.value.run { opened.takeUnless { searching } }
                val pinned = if (cursor == null) {
                    try { gateway.pinnedSessions(project?.id) }
                    catch (error: TalosException) {
                        if (error.reason == TalosException.Reason.UNAUTHORIZED) throw error
                        emptyList()
                    }
                } else null
                val result = if (project == null) gateway.allRecent(cursor) else gateway.projectSessions(project.id, cursor)
                ensureActive()
                val prior = if (cursor == null) emptyList() else recent.value.rows
                val existing = prior.mapTo(mutableSetOf()) { it.id }
                val incoming = (pinned.orEmpty() + result.sessions).filter { existing.add(it.id) }
                val checked = incoming.chunked(4).flatMap { group ->
                    coroutineScope {
                        group.map { row ->
                            async {
                                if (!row.hasActiveTurn) row else try {
                                    row.copy(waitingForInput = gateway.waitingForInput(row.id))
                                } catch (error: TalosException) {
                                    if (error.reason == TalosException.Reason.UNAUTHORIZED) throw error
                                    row
                                }
                            }
                        }.awaitAll()
                    }
                }
                ensureActive()
                if (cursor == null) cursors.clear()
                if (result.nextCursor?.let { it.isBlank() || !cursors.add(it) } == true) {
                    throw TalosException(TalosException.Reason.INVALID_RESPONSE)
                }
                recent.value = Recent(prior + checked, cursor = result.nextCursor)
            } catch (e: TalosException) {
                ensureActive()
                if (e.reason == TalosException.Reason.UNAUTHORIZED) expired()
                else if (e.reason == TalosException.Reason.FORBIDDEN) recent.value = Recent(failed = true)
                else recent.update { it.copy(loading = false, failed = true) }
            }
        }
    }

    fun open(row: SessionSummary? = null) {
        if (!active || selected.value != null || row != null && row !in recent.value.rows) return
        enter(row)
    }

    fun enter(row: SessionSummary?) = enter(row, null)

    fun newAutomation(mode: Mode) = enter(null, mode)

    private fun enter(row: SessionSummary?, mode: Mode?) {
        if (!active) return
        val state = projects.value
        val opened = state.opened.takeUnless { state.searching }
        if (state.searching && row == null || state.catalog && state.opened == null) return
        if (row == null && opened != null && (!state.canEdit || !opened.available)) return
        if (row != null && opened != null && row.projectId != opened.id) return
        val project = opened ?: row?.projectId?.let { id ->
            state.rows.find { it.id == id } ?: SessionProject(id, "", "", 0, false)
        }
        startChat(row, project, mode)
    }

    suspend fun insertFile(file: Attachment, row: SessionSummary?, project: SessionProject?) {
        fun checkOwner() {
            check(active && scope.isActive && selected.value == null && projects.value.opened == null &&
                !projects.value.catalog)
        }
        checkOwner()
        val id = project?.id
        require(file.projectId == null || file.projectId == id)
        val destination = project?.let {
            gateway.projects().single { candidate -> candidate.id == id && candidate.available && candidate.directory == it.directory }
        }
        val session = row?.let {
            require(it.projectId == id)
            gateway.workspaceSession(it.id).also { current -> require(current.id == it.id && current.projectId == id) }
        }
        require(gateway.attachment(file.id, id) == file)
        val key = conversationKey(id, session?.id)
        val draft = vault.read(user, computer.id, key)
        check(draft.requestId == null && draft.acceptedTurn == null && (draft.sessionId == null || draft.sessionId == session?.id))
        check(draft.files.all { it.projectId == null || it.projectId == id })
        currentCoroutineContext().ensureActive()
        checkOwner()
        if (draft.files.none { it.id == file.id }) {
            vault.write(user, computer.id, key, draft.copy(files = draft.files + file))
        }
        currentCoroutineContext().ensureActive()
        checkOwner()
        startChat(session, destination, null)
    }

    private fun startChat(row: SessionSummary?, project: SessionProject?, mode: Mode?) {
        page?.cancel()
        projectJob?.cancel()
        selected.value?.close()
        selected.value = Conversation(scope, gateway, vault, user, computer.id, row, project = project,
            draftScope = draftScope, initialMode = mode, expired = expired)
    }

    fun back() {
        selected.value?.close()
        selected.value = null
        refresh()
    }

    fun visible(active: Boolean) {
        this.active = active
        peers.values.forEach { it.visible(active) }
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
        selected.value?.close()
        peers.values.forEach { it.close() }
        scope.cancel()
    }
}

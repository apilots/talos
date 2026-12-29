package love.talos.android

import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import love.talos.account.AccountComputer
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
) {
    private val scope = CoroutineScope(parent.coroutineContext + SupervisorJob(parent.coroutineContext.job))
    private val recent = MutableStateFlow(Recent())
    val list = recent.asStateFlow()
    private val selected = MutableStateFlow<Conversation?>(null)
    val chat = selected.asStateFlow()
    private var active = true
    private var page: Job? = null

    init { refresh() }

    fun refresh() = fetch(null)
    fun more() {
        if (!recent.value.loading) recent.value.cursor?.let(::fetch)
    }

    private fun fetch(cursor: String?) {
        if (!active) return
        page?.cancel()
        recent.update { it.copy(loading = true, failed = false) }
        page = scope.launch {
            try {
                val result = gateway.recent(cursor)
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
        page?.cancel()
        selected.value = Conversation(scope, gateway, vault, user, computer.id, row, expired)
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
        else if (active) refresh() else page?.cancel()
    }

    fun close() = scope.cancel()
}

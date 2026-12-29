package love.talos.android

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.*
import love.talos.account.*
import love.talos.sdk.*
import love.talos.storage.Vault

private const val SERVICE = "connections.talos.love"

internal class AccountModel(private val api: Talos, private val vault: Vault) : ViewModel() {
    private val state = MutableStateFlow(AccountState(SERVICE))
    val account = state.asStateFlow()
    private val current = MutableStateFlow<Workspace?>(null)
    val workspace = current.asStateFlow()
    private val browser = Channel<LoginAttempt>(Channel.CONFLATED)
    val requests = browser.receiveAsFlow()

    private var credential: Credential? = null
    private var attempt: LoginAttempt? = null
    private var job: Job? = null
    private var revoke: Deferred<Boolean>? = null
    private val foreground = MutableStateFlow(false)

    init { connect() }

    fun visible(value: Boolean) {
        foreground.value = value
        val owner = current.value
        if (owner == null) {
            if (value && state.value.phase == AccountPhase.Directory) refresh()
        } else if (!value) {
            job?.cancel()
            owner.visible(false)
        } else {
            val user = credential ?: return
            replace {
                try {
                    api.verify(user)
                    val computers = api.computers(user)
                    currentCoroutineContext().ensureActive()
                    if (current.value !== owner) return@replace
                    state.update { it.copy(computers = computers.map { c ->
                        AccountComputer(c.nodeId, c.displayName, c.available)
                    }) }
                    owner.retainPeers(computers.filter { it.available }.mapTo(mutableSetOf()) { it.nodeId })
                    if (computers.any { it.nodeId == owner.computer.id && it.available }) owner.visible(true)
                    else this@AccountModel.computers()
                } catch (e: TalosException) {
                    currentCoroutineContext().ensureActive()
                    if (e.reason == TalosException.Reason.UNAUTHORIZED) expired()
                    else {
                        owner.close()
                        current.value = null
                        state.update { it.copy(directoryError = true, refreshing = false) }
                    }
                }
            }
        }
    }

    fun open(request: LoginAttempt, launch: (String) -> Boolean) {
        if (request === attempt && state.value.phase == AccountPhase.Waiting) {
            state.update { it.copy(browserFailed = !launch(request.loginUrl)) }
        }
    }

    fun perform(action: AccountAction) {
        when (action) {
            is AccountAction.SignIn -> signIn(action.registering)
            AccountAction.Cancel -> cancel()
            AccountAction.Reopen -> attempt?.let { browser.trySend(it) }
            AccountAction.Retry -> when ((state.value.phase as? AccountPhase.Failure)?.reason) {
                AccountFailure.Denied, AccountFailure.Expired, AccountFailure.InvalidSession -> signIn(false)
                AccountFailure.Cleanup -> logout()
                else -> connect()
            }
            AccountAction.Refresh -> refresh()
            AccountAction.Logout -> logout()
            is AccountAction.Select -> select(action.id)
        }
    }

    private fun replace(action: suspend () -> Unit) {
        job?.cancel()
        job = viewModelScope.launch {
            try {
                action()
            } catch (e: CancellationException) {
                throw e
            } catch (e: TalosException) {
                ensureActive()
                when (e.reason) {
                    TalosException.Reason.UNAUTHORIZED -> expired()
                    TalosException.Reason.FORBIDDEN -> fail(AccountFailure.Access)
                    else -> fail(AccountFailure.Service)
                }
            } catch (_: Exception) {
                ensureActive()
                fail(AccountFailure.Storage)
            }
        }
    }

    private fun fail(reason: AccountFailure) {
        state.value = AccountState(SERVICE, AccountPhase.Failure(reason), credential?.username)
    }

    private fun connect() = replace {
        state.value = AccountState(SERVICE)
        val saved = vault.credential()
        credential = saved
        api.checkService()
        if (saved == null) state.value = AccountState(SERVICE, AccountPhase.SignedOut)
        else enter(api.verify(saved))
    }

    private suspend fun enter(user: Credential) {
        currentCoroutineContext().ensureActive()
        vault.save(user)
        revoke = null
        credential = user
        attempt = null
        state.value = AccountState(SERVICE, AccountPhase.Directory, user.username)
        directory(user)
    }

    private fun signIn(registering: Boolean) = replace {
        state.value = AccountState(SERVICE)
        api.checkService()
        val request = api.startLogin()
        attempt = request
        state.value = AccountState(SERVICE, AccountPhase.Waiting, userCode = request.userCode, registering = registering)
        browser.trySend(request)
        var interval = request.intervalMs
        try {
            while (true) {
                delay(interval)
                foreground.first { it }
                if (System.currentTimeMillis() >= request.expiresAtMs) {
                    fail(AccountFailure.Expired)
                    break
                }
                when (val result = api.pollLogin(request.loginId)) {
                    is LoginResult.Pending -> interval = result.intervalMs
                    LoginResult.Denied -> { fail(AccountFailure.Denied); break }
                    LoginResult.Expired -> { fail(AccountFailure.Expired); break }
                    is LoginResult.Authenticated -> {
                        currentCoroutineContext().ensureActive()
                        attempt = null
                        state.value = AccountState(SERVICE)
                        try {
                            enter(api.verify(result.credential))
                        } finally {
                            if (credential == null) withContext(NonCancellable) {
                                runCatching { api.logout(result.credential) }
                            }
                        }
                        break
                    }
                }
            }
        } finally {
            if (attempt === request) {
                attempt = null
                viewModelScope.launch { runCatching { api.cancelLogin(request.loginId) } }
            }
        }
    }

    private fun cancel() {
        job?.cancel()
        state.value = AccountState(SERVICE, AccountPhase.SignedOut)
    }

    private suspend fun directory(user: Credential) {
        state.update { it.copy(refreshing = true, directoryError = false) }
        try {
            val rows = api.computers(user).map { AccountComputer(it.nodeId, it.displayName, it.available) }
            currentCoroutineContext().ensureActive()
            state.update { it.copy(computers = rows, refreshing = false) }
        } catch (e: TalosException) {
            if (e.reason == TalosException.Reason.UNAUTHORIZED) throw e
            state.update { it.copy(refreshing = false, directoryError = true) }
        }
    }

    private fun refresh() {
        val user = credential ?: return
        if (!state.value.refreshing) replace { directory(user) }
    }

    private fun select(id: String) {
        val user = credential ?: return
        val directory = state.value
        if (directory.refreshing || directory.directoryError || current.value != null) return
        val row = directory.computers.singleOrNull { it.id == id && it.available } ?: return
        current.value = Workspace(viewModelScope, api.gateway(user, id), vault, user.userId, row, ::expired)
    }

    fun computers() {
        current.value?.close()
        current.value = null
        refresh()
    }

    private fun expired() = logout(invalid = true)

    fun logout(invalid: Boolean = false) {
        current.value?.close()
        current.value = null
        val old = credential
        if (old != null && !invalid) {
            revoke = viewModelScope.async { runCatching { api.logout(old) }.isSuccess }
        }
        credential = null
        state.value = AccountState(SERVICE)
        replace {
            try {
                vault.clear()
            } catch (_: Exception) {
                fail(AccountFailure.Cleanup)
                return@replace
            }
            if (invalid) fail(AccountFailure.InvalidSession)
            else {
                val remote = revoke?.await() ?: true
                currentCoroutineContext().ensureActive()
                state.value = AccountState(SERVICE, AccountPhase.SignedOut, localLogoutOnly = !remote)
            }
        }
    }
}

package love.talos.android

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.*
import love.talos.account.*
import love.talos.sdk.*
import love.talos.sdk.generated.CloudLoginClientKind
import love.talos.sdk.generated.CloudLoginStartRequest
import love.talos.storage.Vault

// Bound the foreground gate independently of the longer timeouts used for turns and SSE.
internal const val FOREGROUND_CHECK_MS = 10_000L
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
    private var loginRetry: CompletableDeferred<Unit>? = null
    private var job: Job? = null
    private var revoke: Deferred<Boolean>? = null
    private val foreground = MutableStateFlow(false)

    init { connect() }

    fun visible(value: Boolean) {
        foreground.value = value
        val owner = current.value
        if (!value) {
            if (owner != null || state.value.phase == AccountPhase.Directory) job?.cancel()
            owner?.visible(false)
        } else if (owner != null || state.value.phase == AccountPhase.Directory) {
            resumeAccount()
        }
    }

    private fun resumeAccount() {
        val user = credential ?: return
        val owner = current.value
        state.update {
            if (it.phase is AccountPhase.Failure) AccountState(SERVICE, username = user.username)
            else it.copy(refreshing = true)
        }
        replace {
            // A fresh connection and a paged directory may each need their own network window.
            foregroundCheck { api.checkService() }
            val verified = foregroundCheck { api.verify(user) }
            val computers = if (owner == null) emptyList() else foregroundCheck {
                api.computers(verified).map { AccountComputer(it.nodeId, it.displayName, it.available) }
            }
            currentCoroutineContext().ensureActive()
            credential = verified
            if (owner == null) {
                state.update { it.copy(username = verified.username) }
                directory(verified)
                return@replace
            }
            if (current.value !== owner) return@replace
            state.value = AccountState(SERVICE, AccountPhase.Directory, verified.username, computers = computers)
            val online = computers.filter { it.available }.mapTo(mutableSetOf()) { it.id }
            if (owner.computer.id in online) {
                owner.retainPeers(online)
                owner.visible(true)
            } else {
                owner.close()
                current.value = null
            }
        }
    }

    private suspend fun <T : Any> foregroundCheck(check: suspend () -> T): T =
        withTimeoutOrNull(FOREGROUND_CHECK_MS) { check() }
            ?: throw TalosException(TalosException.Reason.NETWORK)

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
                else -> when {
                    current.value != null -> resumeAccount()
                    loginRetry != null -> loginRetry?.complete(Unit)
                    else -> connect()
                }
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
            } catch (_: VaultFailure) {
                ensureActive()
                fail(AccountFailure.Storage)
            } catch (_: Exception) {
                ensureActive()
                fail(AccountFailure.Service)
            }
        }
    }

    private fun fail(reason: AccountFailure) {
        state.value = AccountState(SERVICE, AccountPhase.Failure(reason), credential?.username)
    }

    private class VaultFailure : Exception()

    private suspend fun <T> credentialStorage(block: suspend () -> T): T = try {
        block()
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        throw VaultFailure()
    }

    private fun connect() = replace {
        state.value = AccountState(SERVICE)
        val saved = credentialStorage { vault.credential() }
        currentCoroutineContext().ensureActive()
        credential = saved
        if (saved == null) {
            api.retainSession(null)
            state.value = AccountState(SERVICE, AccountPhase.SignedOut)
        } else {
            api.checkService()
            enter(api.verify(saved))
        }
    }

    private suspend fun enter(user: Credential) {
        currentCoroutineContext().ensureActive()
        credentialStorage { vault.save(user) }
        currentCoroutineContext().ensureActive()
        api.retainSession(user)
        revoke = null
        credential = user
        attempt = null
        state.value = AccountState(SERVICE, AccountPhase.Directory, user.username)
        directory(user)
    }

    // Keep the in-memory grant (or issued credential) until an explicit retry or cancellation.
    private suspend fun awaitLoginRetry(resume: AccountState) {
        currentCoroutineContext().ensureActive()
        val retry = CompletableDeferred<Unit>()
        loginRetry = retry
        fail(AccountFailure.Service)
        try { retry.await() } finally { loginRetry = null }
        foreground.first { it }
        state.value = resume
    }

    private suspend fun verifyLogin(candidate: Credential): Credential {
        while (true) {
            try {
                return api.verify(candidate)
            } catch (error: TalosException) {
                if (error.reason != TalosException.Reason.NETWORK && error.reason != TalosException.Reason.UNAVAILABLE) throw error
                awaitLoginRetry(AccountState(SERVICE))
            }
        }
    }

    private fun signIn(registering: Boolean) = replace {
        state.value = AccountState(SERVICE)
        api.checkService()
        val request = api.startLogin(CloudLoginStartRequest(CloudLoginClientKind.mobile, "Talos Android"))
        currentCoroutineContext().ensureActive()
        attempt = request
        val waiting = AccountState(SERVICE, AccountPhase.Waiting, userCode = request.userCode, registering = registering)
        state.value = waiting
        browser.trySend(request)
        var interval = request.intervalMs
        try {
            while (true) {
                delay(minOf(interval, request.expiresAtMs - System.currentTimeMillis()))
                foreground.first { it }
                if (System.currentTimeMillis() >= request.expiresAtMs) {
                    fail(AccountFailure.Expired)
                    break
                }
                val result = try {
                    api.pollLogin(request.loginId)
                } catch (error: TalosException) {
                    currentCoroutineContext().ensureActive()
                    when (error.reason) {
                        TalosException.Reason.UNAUTHORIZED -> { fail(AccountFailure.Expired); break }
                        TalosException.Reason.FORBIDDEN -> { fail(AccountFailure.Denied); break }
                        else -> {
                            awaitLoginRetry(waiting)
                            continue
                        }
                    }
                }
                if (!currentCoroutineContext().isActive && result is LoginResult.Authenticated) {
                    withContext(NonCancellable) { runCatching { api.logout(result.credential) } }
                }
                currentCoroutineContext().ensureActive()
                when (result) {
                    is LoginResult.Pending -> interval = result.intervalMs
                    LoginResult.Denied -> { fail(AccountFailure.Denied); break }
                    LoginResult.Expired -> { fail(AccountFailure.Expired); break }
                    is LoginResult.Authenticated -> {
                        currentCoroutineContext().ensureActive()
                        attempt = null
                        state.value = AccountState(SERVICE)
                        try {
                            enter(verifyLogin(result.credential))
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
            currentCoroutineContext().ensureActive()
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
        if (!foreground.value || directory.phase != AccountPhase.Directory || directory.refreshing ||
            directory.directoryError || current.value != null) return
        val row = directory.computers.singleOrNull { it.id == id && it.available } ?: return
        current.value = Workspace(viewModelScope, api.gateway(user, id), vault, user.userId, row, expired = ::expired)
    }

    fun computers() {
        if (current.value == null) return
        job?.cancel()
        state.update { it.copy(refreshing = false) }
        current.value?.close()
        current.value = null
        refresh()
    }

    private fun expired() = logout(invalid = true)

    fun logout(invalid: Boolean = false) {
        current.value?.close()
        current.value = null
        val old = credential
        api.retainSession(null)
        if (old != null && !invalid) {
            revoke = viewModelScope.async { runCatching { api.logout(old) }.isSuccess }
        }
        credential = null
        state.value = AccountState(SERVICE)
        replace {
            try {
                vault.clear()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                fail(AccountFailure.Cleanup)
                return@replace
            }
            if (invalid) fail(AccountFailure.InvalidSession)
            else {
                state.value = AccountState(SERVICE, AccountPhase.SignedOut)
                if (revoke?.await() == false) {
                    currentCoroutineContext().ensureActive()
                    state.update { it.copy(localLogoutOnly = true) }
                }
            }
        }
    }
}

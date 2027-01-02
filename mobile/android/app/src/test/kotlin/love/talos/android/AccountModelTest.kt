package love.talos.android

import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.*
import love.talos.account.*
import love.talos.sdk.*
import love.talos.sdk.generated.CloudLoginClientKind
import love.talos.sdk.generated.CloudLoginStartRequest
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class AccountModelTest {
    private val alice = Credential("a", "Alice", "test-a")
    private val bob = Credential("b", "Bob", "test-b")
    private val vault = MemoryVault()
    private val api = AccountService()
    private lateinit var model: AccountModel
    private val state get() = model.account.value

    @Before
    fun installMain() = Dispatchers.setMain(StandardTestDispatcher())

    @After
    fun resetMain() {
        if (::model.isInitialized) model.viewModelScope.cancel()
        Dispatchers.resetMain()
    }

    private fun TestScope.start(saved: Credential? = null) {
        vault.saved = saved
        model = AccountModel(api, vault)
        model.visible(true)
        runCurrent()
    }

    @Test
    fun browserReturnRequiresForegroundPollingAndVerifiedIdentity() = runTest {
        start()
        assertEquals(AccountPhase.SignedOut, state.phase)
        api.results.add(LoginResult.Pending(50))
        api.results.add(LoginResult.Authenticated(alice))
        model.perform(AccountAction.SignIn(registering = true))
        val request = model.requests.first()
        assertTrue(state.registering)
        assertEquals(request.userCode, state.userCode)
        model.open(request) { false }
        assertTrue(state.browserFailed)
        model.perform(AccountAction.Reopen)
        model.open(model.requests.first()) { it == request.loginUrl }
        assertFalse(state.browserFailed)
        model.visible(false)
        advanceTimeBy(100)
        assertEquals(2, api.results.size)
        model.visible(true)
        runCurrent()
        assertEquals(1, api.results.size)
        assertEquals(AccountPhase.Waiting, state.phase)
        assertNull(vault.saved)
        advanceTimeBy(49)
        runCurrent()
        assertNull(vault.saved)
        advanceUntilIdle()
        assertEquals(listOf(alice), api.verified)
        assertSame(alice, vault.saved)
        assertEquals(AccountPhase.Directory, state.phase)
        assertEquals(alice.username, state.username)
    }

    @Test
    fun retryAfterPollingOutageUsesTheExistingGrant() = runTest {
        start()
        api.pollError = TalosException.Reason.NETWORK
        model.perform(AccountAction.SignIn(true))
        val original = model.requests.first()
        advanceUntilIdle()
        assertEquals(AccountPhase.Failure(AccountFailure.Service), state.phase)
        assertTrue(api.cancelled.isEmpty())
        api.pollError = null
        api.verifyError = TalosException.Reason.NETWORK
        api.results.add(LoginResult.Authenticated(alice))
        model.perform(AccountAction.Retry)
        runCurrent()
        assertTrue(state.registering)
        assertEquals(original.userCode, state.userCode)
        advanceUntilIdle()
        assertEquals(AccountPhase.Failure(AccountFailure.Service), state.phase)
        assertNull(vault.saved)
        assertTrue(api.logoutAttempts.isEmpty())
        api.verifyError = null
        model.perform(AccountAction.Retry)
        advanceUntilIdle()
        assertEquals(listOf(alice, alice), api.verified)
        assertEquals(AccountPhase.Directory, state.phase)
        assertSame(alice, vault.saved)
        assertEquals(1, api.starts)
    }

    @Test
    fun networkLossDoesNotReportALockedKeystore() = runTest {
        api.networkLost = true
        start(alice)
        assertEquals(AccountPhase.Failure(AccountFailure.Service), state.phase)
        assertEquals(alice, vault.saved)
        api.networkLost = false
        model.perform(AccountAction.Retry)
        runCurrent()
        assertEquals(AccountPhase.Directory, state.phase)
    }

    @Test
    fun foregroundRetryPreservesTheChatUntilVerificationIsUnauthorized() = runTest {
        start(alice)
        model.perform(AccountAction.Select("desk"))
        val workspace = requireNotNull(model.workspace.value)
        workspace.open()
        runCurrent()
        val chat = requireNotNull(workspace.chat.value)
        chat.edit("private")
        model.visible(false)
        api.stalled = true
        model.visible(true)
        advanceTimeBy(FOREGROUND_CHECK_MS)
        runCurrent()
        assertEquals(AccountPhase.Failure(AccountFailure.Service), state.phase)
        assertSame(workspace, model.workspace.value)
        api.stalled = false
        model.visible(false)
        api.verifyError = TalosException.Reason.NETWORK
        model.visible(true)
        runCurrent()
        assertEquals(AccountPhase.Failure(AccountFailure.Service), state.phase)
        chat.send()
        runCurrent()
        assertTrue(api.gateway.requests.isEmpty())
        api.verifyError = null
        api.stalled = true
        model.perform(AccountAction.Retry)
        runCurrent()
        assertEquals(AccountPhase.Connecting, state.phase)
        advanceTimeBy(FOREGROUND_CHECK_MS)
        runCurrent()
        assertEquals(AccountPhase.Failure(AccountFailure.Service), state.phase)
        api.stalled = false
        model.perform(AccountAction.Retry)
        runCurrent()
        assertSame(chat, model.workspace.value?.chat?.value)
        assertEquals("private", chat.chat.value.draft)
        assertFalse(chat.chat.value.loading)
        model.visible(false)
        // The SDK rejects an account mismatch before returning a credential.
        api.verified.clear()
        api.verifyError = TalosException.Reason.UNAUTHORIZED
        model.visible(true)
        runCurrent()
        assertEquals(listOf(alice), api.verified)
        assertNull(model.workspace.value)
        assertNull(vault.saved)
        assertEquals(AccountPhase.Failure(AccountFailure.InvalidSession), state.phase)
        assertTrue(vault.read("a", "desk", null).text.isEmpty())
    }

    @Test
    fun cancelledBrowserRequestCannotBeReopenedOrCompleteLogin() = runTest {
        start()
        model.perform(AccountAction.SignIn(false))
        val request = model.requests.first()
        model.perform(AccountAction.Cancel)
        model.open(request) { throw AssertionError("Launched a cancelled request") }
        advanceUntilIdle()
        assertEquals(listOf(request.loginId), api.cancelled)
        assertEquals(AccountPhase.SignedOut, state.phase)
        assertNull(vault.saved)
    }

    @Test
    fun denialAndExpiryAllowNewAttemptsWithoutPersistingIdentity() = runTest {
        start()
        api.results.add(LoginResult.Denied)
        api.results.add(LoginResult.Expired)
        model.perform(AccountAction.SignIn(false))
        advanceUntilIdle()
        assertEquals(AccountPhase.Failure(AccountFailure.Denied), state.phase)
        model.perform(AccountAction.Retry)
        advanceUntilIdle()
        assertEquals(AccountPhase.Failure(AccountFailure.Expired), state.phase)
        assertNull(vault.saved)
        assertTrue(api.verified.isEmpty())
    }

    @Test
    fun forbiddenVerificationRevokesCandidateAndNeverEntersDirectory() = runTest {
        start()
        api.results.add(LoginResult.Authenticated(alice))
        api.verifyError = TalosException.Reason.FORBIDDEN
        model.perform(AccountAction.SignIn(false))
        advanceUntilIdle()
        assertEquals(AccountPhase.Failure(AccountFailure.Access), state.phase)
        assertEquals(listOf(alice), api.logoutAttempts)
        assertNull(vault.saved)
        assertTrue(state.computers.isEmpty())
    }

    @Test
    fun outageBlocksStaleSelectionUntilRefreshAndSwitchRebindsIdenticalNodeId() = runTest {
        start(alice)
        model.perform(AccountAction.Select("offline"))
        assertNull(model.workspace.value)
        api.directoryError = TalosException.Reason.NETWORK
        model.perform(AccountAction.Refresh)
        runCurrent()
        assertTrue(state.directoryError)
        assertSame(alice, vault.saved)
        model.perform(AccountAction.Select("desk"))
        assertNull(model.workspace.value)
        api.directoryError = null
        model.perform(AccountAction.Refresh)
        runCurrent()
        model.perform(AccountAction.Select("desk"))
        val first = requireNotNull(model.workspace.value)
        api.logoutUnavailable = true
        model.perform(AccountAction.Logout)
        runCurrent()
        assertTrue(state.localLogoutOnly)
        assertNull(vault.saved)
        assertNull(model.workspace.value)
        assertTrue(state.computers.isEmpty())
        assertEquals(listOf(alice), api.logoutAttempts)
        api.results.add(LoginResult.Authenticated(bob))
        model.perform(AccountAction.SignIn(false))
        advanceUntilIdle()
        model.perform(AccountAction.Select("desk"))
        val second = requireNotNull(model.workspace.value)
        assertNotSame(first, second)
        assertEquals("Bob desk", second.computer.name)
        assertEquals(listOf("a" to "desk", "b" to "desk"), api.connections)
    }

    @Test
    fun unauthorizedRestoreAndDirectoryRefreshClearLocalIdentity() = runTest {
        api.verifyError = TalosException.Reason.UNAUTHORIZED
        start(alice)
        assertEquals(AccountPhase.Failure(AccountFailure.InvalidSession), state.phase)
        assertNull(vault.saved)
        api.verifyError = null
        api.results.add(LoginResult.Authenticated(bob))
        model.perform(AccountAction.Retry)
        advanceUntilIdle()
        assertSame(bob, vault.saved)
        api.directoryError = TalosException.Reason.UNAUTHORIZED
        model.perform(AccountAction.Refresh)
        advanceUntilIdle()
        assertEquals(AccountPhase.Failure(AccountFailure.InvalidSession), state.phase)
        assertNull(vault.saved)
        assertNull(state.username)
        assertTrue(state.computers.isEmpty())
        model.perform(AccountAction.Select("desk"))
        assertNull(model.workspace.value)
    }

    private class AccountService : Talos {
        val results = ArrayDeque<LoginResult>()
        val verified = mutableListOf<Credential>()
        val logoutAttempts = mutableListOf<Credential>()
        val cancelled = mutableListOf<String>()
        val connections = mutableListOf<Pair<String, String>>()
        val gateway = TestGateway()
        var starts = 0
        var pollError: TalosException.Reason? = null
        var logoutUnavailable = false
        var verifyError: TalosException.Reason? = null
        var directoryError: TalosException.Reason? = null

        var stalled = false
        var networkLost = false
        override suspend fun checkService() {
            if (networkLost) throw java.net.UnknownHostException()
            if (stalled) kotlinx.coroutines.awaitCancellation()
        }
        override suspend fun startLogin(request: CloudLoginStartRequest): LoginAttempt {
            assertEquals(CloudLoginClientKind.mobile, request.client_kind)
            assertEquals("Talos Android", request.client_name)
            starts++
            return LoginAttempt("login", "https://example.test", "CODE", Long.MAX_VALUE, 10)
        }
        override suspend fun pollLogin(loginId: String): LoginResult {
            pollError?.let { throw TalosException(it) }
            return results.removeFirst()
        }
        override suspend fun cancelLogin(loginId: String) {
            cancelled.add(loginId)
        }

        override suspend fun verify(credential: Credential): Credential {
            verified.add(credential)
            verifyError?.let { throw TalosException(it) }
            return credential
        }

        override suspend fun computers(credential: Credential): List<Computer> {
            directoryError?.let { throw TalosException(it) }
            return listOf(Computer("offline", "Laptop", false), Computer("desk", "${credential.username} desk", true))
        }

        override suspend fun logout(credential: Credential) {
            logoutAttempts.add(credential)
            if (logoutUnavailable) throw TalosException(TalosException.Reason.NETWORK)
        }

        override fun gateway(credential: Credential, nodeId: String): Gateway {
            connections.add(credential.userId to nodeId)
            return gateway
        }
    }
}

package love.talos.account

data class AccountState(
    val serviceName: String,
    val phase: AccountPhase = AccountPhase.Connecting,
    val username: String? = null,
    val userCode: String = "",
    val registering: Boolean = false,
    val browserFailed: Boolean = false,
    val localLogoutOnly: Boolean = false,
    val computers: List<AccountComputer> = emptyList(),
    val refreshing: Boolean = false,
    val directoryError: Boolean = false,
) {
    override fun toString() = "AccountState(phase=$phase)"
}

data class AccountComputer(val id: String, val name: String, val available: Boolean)

sealed interface AccountPhase {
    data object Connecting : AccountPhase
    data object SignedOut : AccountPhase
    data object Waiting : AccountPhase
    data object Directory : AccountPhase
    data class Failure(val reason: AccountFailure) : AccountPhase
}

enum class AccountFailure { Service, Denied, Expired, Access, Storage, Cleanup, InvalidSession }

sealed interface AccountAction {
    data class SignIn(val registering: Boolean) : AccountAction
    data object Reopen : AccountAction
    data object Cancel : AccountAction
    data object Retry : AccountAction
    data object Refresh : AccountAction
    data object Logout : AccountAction
    data class Select(val id: String) : AccountAction
}

package love.talos.sdk

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

@Serializable
sealed interface GitPlacement {
    @Serializable @SerialName("checkoutBranch")
    data class Checkout(val name: String) : GitPlacement

    @Serializable @SerialName("createBranch")
    data class Branch(val name: String, val baseRef: String? = null) : GitPlacement

    @Serializable @SerialName("createWorktree")
    data class Worktree(val baseRef: String? = null) : GitPlacement
}

private val gitJson = Json { classDiscriminator = "kind" }

fun encodeGit(placement: GitPlacement): String = gitJson.encodeToString(placement)

fun decodeGit(source: String): GitPlacement = try {
    gitJson.decodeFromString<GitPlacement>(source)
} catch (_: IllegalArgumentException) {
    fail()
}

internal fun JsonObjectBuilder.addGitPlacement(placement: GitPlacement, newSession: Boolean, projectId: String?) {
    if (!newSession || projectId.isNullOrBlank()) fail(INVALID_REQUEST)
    val valid = when (placement) {
        is GitPlacement.Checkout -> placement.name.isNotBlank()
        is GitPlacement.Branch -> placement.name.isNotBlank() && placement.baseRef?.isBlank() != true
        is GitPlacement.Worktree -> placement.baseRef?.isBlank() != true
    }
    if (!valid) fail(INVALID_REQUEST)
    put("gitPlacement", gitJson.encodeToJsonElement(placement))
}

@Serializable
data class GitCheckout(val checkoutRoot: String, val currentBranch: String? = null, val branches: List<GitBranch>)

@Serializable
data class GitBranch(val name: String, val fullRef: String, val kind: String) {
    val local get() = kind == "local"
}

@Serializable
data class GitRecovery(val path: String, val revision: ULong)

@Serializable
data class GitRemoval(
    val operationId: String, val state: String, val checkout: String, val branch: String,
    val head: String, val mergedInto: String, val mergeCommit: String,
)

@Serializable
data class GitWorktree(
    val checkout: String? = null, val unavailable: Boolean, val nativeRecovery: GitRecovery? = null,
    val removal: GitRemoval? = null, val worktrees: List<Entry>,
) {
    @Serializable data class Entry(val checkout: String, val sessionId: String? = null)
    val unavailablePath get() = if (unavailable) checkout ?: nativeRecovery?.path else null

    fun candidates(sessionId: String, list: GitWorktree): List<String> = list.worktrees.filter {
        (it.sessionId == null && it.checkout != checkout) ||
            (nativeRecovery != null && it.sessionId == sessionId && it.checkout == checkout)
    }.map { it.checkout }
}

interface GitGateway {
    suspend fun projectCheckout(projectId: String): GitCheckout? = fail(UNAVAILABLE)
    suspend fun sessionCheckout(sessionId: String): GitCheckout? = fail(UNAVAILABLE)
    suspend fun worktree(sessionId: String, list: Boolean = false): GitWorktree = fail(UNAVAILABLE)
    suspend fun repairWorktree(sessionId: String, checkout: String?, expected: GitRecovery? = null): GitWorktree = fail(UNAVAILABLE)
    suspend fun respondRemoval(sessionId: String, removal: GitRemoval, remove: Boolean): GitWorktree = fail(UNAVAILABLE)
}

internal class ComputerGit(private val http: Transport) : GitGateway {
    override suspend fun projectCheckout(projectId: String) = checkout("project", projectId)
    override suspend fun sessionCheckout(sessionId: String) = checkout("session", sessionId)

    private suspend fun checkout(kind: String, id: String): GitCheckout? {
        if (id.isBlank()) fail(INVALID_REQUEST)
        val response = http.post("v1/git/checkout/read", buildJsonObject {
            putJsonObject("source") {
                put("kind", kind)
                put(kind + "Id", id)
            }
        })
        if (response["checkout"] == JsonNull) return null
        val current = response.obj("checkout").read<GitCheckout>()
        if (current.checkoutRoot.isBlank() || current.branches.distinctBy { it.fullRef }.size != current.branches.size ||
            current.branches.any { it.name.isBlank() || it.fullRef.isBlank() || it.kind !in setOf("local", "remoteTracking") }) fail()
        return current
    }

    override suspend fun worktree(sessionId: String, list: Boolean) =
        manage(sessionId, if (list) "list" else "status") {}

    override suspend fun repairWorktree(sessionId: String, checkout: String?, expected: GitRecovery?): GitWorktree {
        if (checkout?.isBlank() == true || expected?.path?.isBlank() == true) fail(INVALID_REQUEST)
        val action = when {
            expected != null -> "recoverWithFreshContext"
            checkout != null -> "rebind"
            else -> "unbind"
        }
        return manage(sessionId, action) {
            if (checkout != null || expected != null) put("checkout", checkout)
            if (expected != null) put("expected", wire.encodeToJsonElement(expected))
        }
    }

    override suspend fun respondRemoval(sessionId: String, removal: GitRemoval, remove: Boolean): GitWorktree {
        if (removal.state != "pendingApproval" || worktree(sessionId).removal != removal) fail(INVALID_REQUEST)
        return manage(sessionId, "respondRemoval") {
            put("operationId", removal.operationId)
            putJsonObject("response") {
                put("type", "externalPermission")
                putJsonObject("response") {
                    put("type", if (remove) "selectedOption" else "cancelled")
                    if (remove) put("optionId", "remove")
                }
            }
        }
    }

    private suspend fun manage(sessionId: String, action: String, body: JsonObjectBuilder.() -> Unit): GitWorktree {
        if (sessionId.isBlank()) fail(INVALID_REQUEST)
        val result = http.post("v1/git/worktree/manage", buildJsonObject {
            put("sessionId", sessionId)
            put("action", action)
            body()
        }).read<GitWorktree>()
        if (result.nativeRecovery?.path?.isBlank() == true || result.checkout?.isBlank() == true ||
            result.worktrees.any { it.checkout.isBlank() } || result.worktrees.distinctBy { it.checkout }.size != result.worktrees.size ||
            result.removal?.run { listOf(operationId, checkout, branch, head, mergedInto, mergeCommit).any { it.isBlank() } } == true) fail()
        return result
    }
}

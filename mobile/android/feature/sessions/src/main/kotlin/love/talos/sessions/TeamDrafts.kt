package love.talos.sessions

import kotlinx.coroutines.*
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import love.talos.sdk.TeamMember
import love.talos.storage.Draft
import love.talos.storage.Vault

/** Workspace-owned writes survive closing a chat. Reopening waits for the last edit. */
class TeamDrafts(
    private val vault: Vault, private val user: String, private val computer: String,
    private val scope: CoroutineScope,
) {
    private val mutex = Mutex()

    private fun route(member: TeamMember): String {
        require(member.agentRef.nodeId == computer && !member.conversationSessionId.isNullOrBlank())
        return "/team/${member.id.length}:${member.id}/${member.conversationSessionId}"
    }

    suspend fun restore(member: TeamMember): Draft = mutex.withLock {
        vault.read(user, computer, route(member)).also { draft ->
            require(draft.sessionId == null || draft.sessionId == member.conversationSessionId)
            require(draft.files.none { it.projectId != null })
        }
    }

    fun save(member: TeamMember, draft: Draft) = scope.async(start = CoroutineStart.UNDISPATCHED) {
        mutex.withLock {
            try {
                ensureActive()
                require(draft.files.none { it.projectId != null })
                vault.write(user, computer, route(member), draft.copy(sessionId = member.conversationSessionId))
                true
            } catch (cancel: CancellationException) {
                throw cancel
            } catch (_: Exception) {
                false
            }
        }
    }
}

package love.talos.sdk

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

sealed interface SwarmAction {
    data object Confirm : SwarmAction
    data object Cancel : SwarmAction
    data class Edit(val plan: SessionSwarm.Plan) : SwarmAction
}

/** Only owner-visible state. Keep assignment identities and execution roots out of the client. */
@Serializable
data class SessionSwarm(
    val taskId: String,
    val revision: Revision,
    val objective: String,
    val status: Status,
    val plan: Plan,
    val progress: List<Progress>,
    val latestSeq: Long,
) {
    @Serializable
    enum class Status(val isLive: Boolean = false) {
        @SerialName("pendingConfirmation") PENDING(true),
        @SerialName("active") ACTIVE(true),
        @SerialName("cancelling") CANCELLING(true),
        @SerialName("cancelled") CANCELLED,
        @SerialName("completed") COMPLETED,
        @SerialName("failed") FAILED,
    }

    @Serializable
    data class Revision(val objectiveRevision: Long, val planRevision: Long)

    @Serializable
    data class Plan(val members: List<Member>, val successCriteria: List<String>, val costWarning: String) {
        val hasValidText: Boolean get() {
            fun valid(text: String) = text.isNotBlank() && '\u0000' !in text && text.encodeToByteArray().size <= 4096
            return members.isNotEmpty() && members.all { valid(it.responsibility) } &&
                successCriteria.isNotEmpty() && successCriteria.all(::valid)
        }
    }

    @Serializable
    data class Member(
        val memberId: String, val name: String, val responsibility: String, val dependsOn: List<String>, val role: Role,
    )

    @Serializable
    enum class Role {
        @SerialName("worker") WORKER,
        @SerialName("verifier") VERIFIER,
        @SerialName("integrator") INTEGRATOR,
    }

    @Serializable
    data class Progress(val memberId: String, val state: State)

    @Serializable
    enum class State {
        @SerialName("pending") PENDING,
        @SerialName("running") RUNNING,
        @SerialName("completed") COMPLETED,
        @SerialName("failed") FAILED,
    }

    internal fun validate() {
        if (taskId.isBlank() || latestSeq < 0 || revision.objectiveRevision < 0 || revision.planRevision < 0) fail()
        val ids = mutableSetOf<String>()
        for (member in plan.members) if (member.memberId.isBlank() || !ids.add(member.memberId)) fail()
        for (row in progress) if (!ids.remove(row.memberId)) fail()
    }
}

@Serializable
data class SwarmBoard(val posts: List<Post>, val latestSeq: Long, val hasMore: Boolean) {
    @Serializable
    data class Post(val seq: Long, val sender: String, val body: String)
}

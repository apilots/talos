package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

interface TeamGateway {
    suspend fun teams(): List<AgentTeam> = fail(UNAVAILABLE)
    suspend fun createTeam(id: String, name: String): AgentTeam = fail(UNAVAILABLE)
    suspend fun teamMembers(teamId: String? = null): List<TeamMember> = fail(UNAVAILABLE)
    suspend fun teamMember(id: String): TeamMember = fail(UNAVAILABLE)
    suspend fun saveMember(draft: TeamDraft, original: TeamMember? = null): TeamMember = fail(UNAVAILABLE)
    suspend fun deleteMember(member: TeamMember): Unit = fail(UNAVAILABLE)
    suspend fun transferMember(member: TeamMember, target: String?, successor: TeamMember?): Unit = fail(UNAVAILABLE)
    /** Last activity of the verified Primary, or null when reserved but not yet created. */
    suspend fun primaryLastActivity(member: TeamMember, sessionId: String): Long? = fail(UNAVAILABLE)
    suspend fun verifyPrimary(member: TeamMember, sessionId: String): Boolean = primaryLastActivity(member, sessionId) != null
    suspend fun sendAgentAdmission(member: TeamMember, text: String, requestId: String): Admission = fail(UNAVAILABLE)
    suspend fun sendAgent(member: TeamMember, text: String, requestId: String): String {
        val session = member.conversationSessionId ?: fail(INVALID_REQUEST)
        sendAgentAdmission(member, text, requestId)
        return session
    }
    suspend fun agentFiles(member: TeamMember, cursor: String? = null): AttachmentPage = fail(UNAVAILABLE)
    suspend fun agentWork(member: TeamMember): List<SessionSummary> = fail(UNAVAILABLE)
    suspend fun workStatus(member: TeamMember, sessionId: String): Snapshot = fail(UNAVAILABLE)
    suspend fun delegations(sessionId: String, cancelId: String? = null): List<TeamDelegation> = fail(UNAVAILABLE)
    suspend fun delegationSnapshot(sessionId: String, cancelId: String? = null): TeamDelegations =
        TeamDelegations(delegations(sessionId, cancelId))
    suspend fun exchange(sessionId: String, requestId: String): List<TeamMessage> = fail(UNAVAILABLE)
}

@Serializable
data class AgentTeam(val teamId: String, val nodeId: String, val name: String, val isDefault: Boolean)

@Serializable
data class TeamRef(val nodeId: String, val agentId: String)

@Serializable
data class TeamMetadata(
    val agentRef: TeamRef,
    val metadataRevision: Long,
    internal val avatar: JsonObject,
    internal val modelSelection: JsonObject? = null,
) {
    val material get() = avatar.string("material")
    val color get() = avatar.string("color")
    val shape get() = avatar.string("shape")
    fun options(provider: String, catalog: ProviderCatalog): ProviderOptions {
        val ref = modelSelection?.obj("modelRef") ?: return ProviderOptions(provider)
        val source = ref.required("provider")
        val id = ref.required("id")
        val model = catalog.models.find { it.provider == source && it.id == id } ?: ProviderModel(source, id, id)
        return ProviderOptions(provider, model, modelSelection.string("reasoningEffort"))
    }

    val imageId get() = avatar.string("fileId").takeIf { avatar.string("type") == "image" }
}

@Serializable
data class TeamActivitySummary(val lastActivityAt: Long)

@Serializable
data class TeamMember(
    val agentRef: TeamRef,
    val name: String,
    val teamId: String,
    val role: String,
    val enabled: Boolean,
    val available: Boolean,
    val system: Boolean,
    val providerKind: String,
    val definitionRevision: Long,
    val conversationSessionId: String? = null,
    val metadata: TeamMetadata? = null,
    val description: String = "",
    val activity: TeamActivitySummary? = null,
) {
    val id get() = agentRef.agentId
    val leader get() = role == "leader"
}

data class TeamDraft(
    val id: String, val teamId: String, val name: String = "", val description: String = "",
    val enabled: Boolean = true, val provider: String = "kernel", val color: String? = null, val shape: String? = null,
    val imageId: String? = null,
    /** Null preserves existing provider options. A selection with no model restores the default. */
    val selection: ProviderOptions? = null,
    val material: String? = null,
)

@Serializable
data class TeamDelegations(val items: List<TeamDelegation>, val completedIds: List<String> = emptyList())

@Serializable
data class TeamDelegation(
    val id: String, val requestId: String, val agentId: String, val queued: Boolean,
    val waitingSessionIds: List<String> = emptyList(),
)

@Serializable
data class TeamMessage(val sender: String, val recipient: String, val text: String)

@Serializable
private class TeamRows(val data: List<AgentTeam>)

@Serializable
private class MemberRows(val data: List<JsonObject>, val nextCursor: String? = null)

internal class ComputerTeams(private val http: Transport) : TeamConversations(http) {
    private fun AgentTeam.checked(): AgentTeam {
        if (nodeId != node) fail(FORBIDDEN)
        if (teamId.isBlank()) fail()
        return this
    }

    override suspend fun teams(): List<AgentTeam> {
        val rows = http.api.agentTeamList(queryParams("nodeId" to node)).read<TeamRows>().data
        if (rows.distinctBy { it.teamId }.size != rows.size) fail()
        return rows.map { it.checked() }
    }

    override suspend fun createTeam(id: String, name: String): AgentTeam {
        val title = name.trim()
        if (id.isBlank() || id.trim() != id || title.codePointCount(0, title.length) !in 1..80) fail(INVALID_REQUEST)
        val row = http.api.agentTeamCreate(buildJsonObject {
            put("nodeId", node)
            put("teamId", id)
            put("name", title)
        }).read<AgentTeam>().checked()
        if (row.teamId != id) fail()
        return row
    }

    override suspend fun teamMembers(teamId: String?): List<TeamMember> {
        if (teamId?.isBlank() == true) fail(INVALID_REQUEST)
        val members = mutableMapOf<String, TeamMember>()
        val seen = mutableSetOf<String>()
        var cursor: String? = null
        do {
            val page = http.api.agentList(queryParams("cursor" to cursor, "limit" to "100",
                "nodeId" to node, "teamId" to teamId)).read<MemberRows>()
            for (row in page.data) {
                if (row.obj("agentRef").required("nodeId") != node) fail(FORBIDDEN)
                if (teamId == null && row.string("teamId") == null && row.string("role") == null) continue
                val member = checked(row.read<TeamMember>())
                if (teamId != null && member.teamId != teamId) fail(FORBIDDEN)
                members.putIfAbsent(member.id, member)
            }
            cursor = page.nextCursor
            if (cursor != null && (cursor.isBlank() || !seen.add(cursor))) fail()
        } while (cursor != null)
        return members.values.toList()
    }

    private fun profile(info: JsonObject, id: String): TeamMember {
        val definition = info.obj("definition")
        val member = checked(info.obj("summary").read<TeamMember>())
        if (member.id != id || definition.required("agentId") != id ||
            definition.required("providerKind") != member.providerKind ||
            definition.string("conversationSessionId") != member.conversationSessionId) fail(FORBIDDEN)
        return member.copy(description = definition.string("description") ?: fail())
    }

    override suspend fun teamMember(id: String): TeamMember {
        if (!id.validComponent()) fail(INVALID_REQUEST)
        val request = buildJsonObject { put("agentRef", wire.encodeToJsonElement(TeamRef(node, id))) }
        return profile(http.api.agentRead(request), id)
    }

    override suspend fun saveMember(draft: TeamDraft, original: TeamMember?): TeamMember {
        val name = draft.name.trim()
        if (name.codePointCount(0, name.length) !in 1..256 || draft.teamId.isBlank()) fail(INVALID_REQUEST)
        if (original == null) {
            if (!draft.id.matches(Regex("[a-z0-9_-]{1,128}"))) fail(INVALID_REQUEST)
        } else {
            checked(original)
            if (original.id != draft.id || original.teamId != draft.teamId || original.providerKind != draft.provider) {
                fail(INVALID_REQUEST)
            }
        }
        val options = draft.selection
        val selection = when {
            options == null -> original?.metadata?.modelSelection ?: JsonNull
            options.provider != draft.provider || options.permission != null -> fail(INVALID_REQUEST)
            options.model == null -> if (options.effort == null) JsonNull else fail(INVALID_REQUEST)
            else -> {
                val catalog = ComputerProviders(http).providerCatalog(draft.provider, original?.id)
                val choice = catalog.models.singleOrNull {
                    it.provider == options.model.provider && it.id == options.model.id
                } ?: fail(INVALID_REQUEST)
                val previous = original?.metadata
                if (previous != null && previous.options(draft.provider, catalog) == options) previous.modelSelection ?: JsonNull
                else choice.selection(options.effort)
            }
        }
        val image = draft.imageId
        if (image != null) {
            if (draft.color != null || draft.shape != null || draft.material != null) fail(INVALID_REQUEST)
            val file = ComputerAttachments(http, http.userId).attachment(image)
            if (!file.isImage || file.projectId != null) fail(INVALID_REQUEST)
        }
        val body = buildJsonObject {
            put("agentRef", wire.encodeToJsonElement(TeamRef(node, draft.id)))
            put("name", name)
            put("description", draft.description)
            put("enabled", draft.enabled)
            put("modelSelection", selection)
            val avatar = original?.metadata?.avatar
            if (image != null) putJsonObject("avatar") {
                put("type", "image")
                put("fileId", image)
            } else if (avatar != null && draft.color == null && draft.shape == null && draft.material == null) put("avatar", avatar)
            else putJsonObject("avatar") {
                put("type", "preset")
                val existing = original?.metadata
                put("color", draft.color ?: existing?.color ?: "ink")
                put("shape", draft.shape ?: existing?.shape ?: "orbit")
                (draft.material ?: existing?.material?.takeIf { draft.shape == null })
                    ?.let { put("material", it) }
            }
            if (original == null) {
                put("teamId", draft.teamId)
                put("providerKind", draft.provider)
            } else {
                put("expectedDefinitionRevision", original.definitionRevision)
                put("expectedMetadataRevision", JsonPrimitive(original.metadata?.metadataRevision))
            }
        }
        val result = if (original == null) http.api.agentCreate(body)
            else http.api.agentUpdate(body)
        val member = profile(result, draft.id)
        if (member.teamId != draft.teamId || member.providerKind != draft.provider) fail(FORBIDDEN)
        return member
    }

    override suspend fun deleteMember(member: TeamMember) {
        checked(member)
        val result = http.api.agentDelete(buildJsonObject {
            put("agentRef", wire.encodeToJsonElement(member.agentRef))
            put("expectedDefinitionRevision", member.definitionRevision)
        })
        if (result.obj("agentRef").read<TeamRef>() != member.agentRef) fail(FORBIDDEN)
    }

    override suspend fun transferMember(member: TeamMember, target: String?, successor: TeamMember?) {
        checked(member)
        if (target == null && successor == null || target?.isBlank() == true || target == member.teamId) fail(INVALID_REQUEST)
        if (successor != null) {
            checked(successor)
            if (!member.leader || successor.leader || successor.id == member.id ||
                successor.teamId != member.teamId) fail(INVALID_REQUEST)
        }
        val transfer = buildJsonObject {
            put("agentRef", wire.encodeToJsonElement(member.agentRef))
            put(if (target == null) "expectedLeaderRevision" else "expectedMetadataRevision",
                member.metadata?.metadataRevision ?: 0L)
            if (target != null) put("targetTeamId", target)
            if (successor != null) {
                put("successorAgentId", successor.id)
                put("expectedSuccessorRevision", successor.metadata?.metadataRevision ?: 0L)
            }
        }
        val result = if (target == null) http.api.agentHandoff(transfer) else http.api.agentMoveTeam(transfer)
        val previous = checked(result.obj(if (target == null) "previousLeader" else "agent").read<TeamMember>())
        if (previous.id != member.id || previous.teamId != (target ?: member.teamId)) fail()
        if (target == null && (previous.leader || result.required("teamId") != member.teamId)) fail()
        if (successor != null) {
            val leader = checked(result.obj(if (target == null) "newLeader" else "newSourceLeader").read<TeamMember>())
            if (leader.id != successor.id || !leader.leader || leader.teamId != member.teamId) fail()
        }
    }
}

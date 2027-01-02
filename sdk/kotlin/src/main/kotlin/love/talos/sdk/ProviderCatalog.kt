package love.talos.sdk

import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

@Serializable
private class Providers(val data: List<Item>) {
    @Serializable class Item(val providerKind: String, val available: Boolean)
}

@Serializable
private class Catalog(
    val models: List<Model>,
    val defaultModelSelection: Selection,
    val agentInput: List<String>? = null,
    val permissionModes: List<String>? = null,
    val defaultPermissionMode: String? = null,
) {
    @Serializable class Model(
        val id: String, val provider: String, val name: String? = null, val input: List<String>? = null,
        val selection_capabilities: Capabilities? = null, val reasoning_effort: String? = null,
        val reasoning_reset: String? = null,
    )
    @Serializable class Capabilities(
        val reasoning: String, val reasoning_efforts: List<String> = emptyList(), val default_reasoning_effort: String? = null,
    )

    fun project(): ProviderCatalog {
        val choices = models.filter { it.id.isNotBlank() && it.provider.isNotBlank() }.map {
            val caps = it.selection_capabilities
            val efforts = when (caps?.reasoning) {
                "effort" -> caps.reasoning_efforts
                "toggle" -> listOfNotNull(it.reasoning_effort)
                else -> emptyList()
            }
            ProviderModel(it.provider, it.id, it.name?.takeIf(String::isNotBlank) ?: it.id,
                efforts, caps?.default_reasoning_effort?.takeUnless { _ -> caps.reasoning == "none" },
                it.reasoning_reset ?: "off", defaultModelSelection.agentOptions != null,
                agentInput ?: it.input.orEmpty(), caps?.reasoning == "toggle")
        }
        if (choices.distinctBy { it.provider to it.id }.size != choices.size) fail()
        val default = defaultModelSelection.model(choices, agentInput.orEmpty())
        return ProviderCatalog(choices, permissionModes.orEmpty().filter { it in knownPermissions }.distinct(),
            defaultPermissionMode?.takeIf { it in knownPermissions }, default.input, default, defaultModelSelection.reasoningEffort)
    }
}

@Serializable
private class Selection(
    val modelRef: Ref,
    val agentOptions: JsonObject? = null,
    val reasoningEffort: String? = null,
) {
    @Serializable class Ref(val provider: String, val id: String)
    fun model(choices: List<ProviderModel>, input: List<String>) =
        choices.firstOrNull { it.provider == modelRef.provider && it.id == modelRef.id }
            ?: ProviderModel(modelRef.provider, modelRef.id, modelRef.id, managed = agentOptions != null, input = input)
}

@Serializable
private class SessionConfig(
    val id: String, val title: String, val userId: String, val nodeId: String, val providerKind: String,
    val boundAgentId: String? = null, val projectId: String? = null, val sessionKind: String,
    val modelSelection: Selection, val effectiveMode: String? = null,
) {
    fun project(catalog: ProviderCatalog) = ProviderSettings(id, title, providerKind, boundAgentId, catalog,
        modelSelection.model(catalog.models, if (modelSelection.modelRef.id.isEmpty()) catalog.defaultInput else emptyList()),
        modelSelection.reasoningEffort, effectiveMode?.takeIf { it in knownPermissions }, userId, nodeId)
}

internal class ComputerProviders(private val http: Transport) : ProviderGateway {
    private val node get() = http.nodeId ?: fail(INVALID_REQUEST)

    override suspend fun providers(): List<String> {
        if (!node.validComponent()) fail(INVALID_REQUEST)
        val response = http.api.agentProviderList().read<Providers>()
        return response.data.filter { it.available && it.providerKind in knownProviders }.map { it.providerKind }.distinct()
    }

    override suspend fun providerCatalog(
        provider: String,
        agentId: String?,
        refresh: Boolean,
        prewarm: String?,
    ): ProviderCatalog {
        if (provider !in knownProviders || agentId?.isBlank() == true) fail(INVALID_REQUEST)
        val base = if (agentId == null) mapOf("nodeId" to node, "providerKind" to provider)
            else mapOf("agentId" to agentId, "nodeId" to node)
        val withRefresh = if (refresh) base + ("refresh" to "true") else base
        val params = if (agentId == null && prewarm != null) withRefresh + ("prewarm" to prewarm) else withRefresh
        return http.api.modelList(params.asParams()).read<Catalog>().project()
    }

    override suspend fun leaveDraftPrewarm() {
        runCatching {
            http.api.modelList(mapOf("nodeId" to node, "prewarm" to "leave").asParams())
        }
    }

    private fun check(row: JsonObject, id: String, provider: String, agent: String?): SessionConfig {
        val session = row.obj("session").read<SessionConfig>()
        if (session.id != id) fail()
        if (session.nodeId != node || session.userId != http.userId || session.providerKind != provider ||
            session.boundAgentId != agent || (agent != null && (session.sessionKind != "primary" || session.projectId != null))
        ) fail(FORBIDDEN)
        return session
    }

    override suspend fun providerSettings(sessionId: String, provider: String, agentId: String?, refresh: Boolean): ProviderSettings {
        val response = try {
            http.api.sessionGet(sessionParams(sessionId))
        } catch (e: TalosException) {
            if (agentId == null || e.code !in listOf("sessionNotFound", "resourceNotFound")) throw e
            val member = ComputerTeams(http).teamMember(agentId)
            if (!member.enabled || !member.available || member.providerKind != provider ||
                member.conversationSessionId != sessionId) fail(FORBIDDEN)
            val catalog = providerCatalog(provider, agentId, refresh)
            val selection = member.metadata?.modelSelection?.read<Selection>()
            val model = selection?.model(catalog.models, catalog.defaultInput) ?: catalog.defaultModel
            return ProviderSettings(sessionId, member.name, provider, agentId,
                catalog.copy(models = emptyList(), permissions = emptyList()), model,
                if (selection != null) selection.reasoningEffort else catalog.defaultEffort, null, http.userId, node)
        }
        val session = check(response, sessionId, provider, agentId)
        return session.project(providerCatalog(provider, agentId, refresh))
    }

    override suspend fun updateProviderSettings(
        expected: ProviderSettings, change: ProviderChange, confirmed: Boolean,
    ): ProviderSettings {
        if (expected.userId != http.userId || expected.nodeId != node) fail(FORBIDDEN)
        val id = expected.sessionId
        val patch = buildJsonObject {
            put("sessionId", id)
            put("currentDirectory", JsonNull)
            when (change) {
                is ProviderChange.Model -> {
                    if (change.choice !in expected.catalog.models) fail(INVALID_REQUEST)
                    putJsonObject("conf") {
                        put("modelSelection", change.choice.selection(change.effort))
                        put("userPermissionMode", JsonNull)
                    }
                }
                is ProviderChange.Permission -> {
                    if (expected.agentId != null || expected.catalog.permissions.isEmpty() ||
                        (!confirmed && change.requiresConfirmation(expected.effectivePermission))) fail(INVALID_REQUEST)
                    if (change.mode == null) {
                        if (expected.catalog.defaultPermission == null) fail(INVALID_REQUEST)
                        put("conf", JsonNull)
                        put("resetPermissionMode", true)
                    } else {
                        if (change.mode !in expected.catalog.permissions) fail(INVALID_REQUEST)
                        putJsonObject("conf") {
                            put("modelSelection", JsonNull)
                            put("userPermissionMode", change.mode)
                        }
                    }
                }
            }
        }
        if (providerSettings(id, expected.provider, expected.agentId) != expected) fail(INVALID_REQUEST)
        if (http.api.sessionActiveTurn(sessionParams(id))["activeTurn"] != JsonNull) fail(INVALID_REQUEST)
        currentCoroutineContext().ensureActive()
        val saved = check(http.api.sessionPatch(patch), id, expected.provider, expected.agentId)
        return saved.project(expected.catalog)
    }
}

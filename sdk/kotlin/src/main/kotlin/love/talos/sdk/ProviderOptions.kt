package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

internal val knownProviders = setOf("kernel", "codex", "claude", "antigravity", "pi")
internal val knownPermissions = setOf("askForApproval", "approveForMe", "fullAccess")

@Serializable
data class ProviderModel(
    val provider: String,
    val id: String,
    val name: String,
    val efforts: List<String> = emptyList(),
    val defaultEffort: String? = null,
    val reset: String = "off",
    val managed: Boolean = false,
    val input: List<String> = emptyList(),
    val toggle: Boolean = false,
) {
    fun accepts(file: Attachment) = (if (file.isImage) "image" else "file") in input

    internal fun selection(effort: String?): JsonObject {
        if (provider.isBlank() || id.isBlank() || (effort != null && effort !in efforts && effort != defaultEffort) ||
            (effort == null && reset == "required")) fail(INVALID_REQUEST)
        return buildJsonObject {
            putJsonObject("modelRef") {
                put("provider", provider)
                put("id", id)
            }
            put("reasoningEffort", effort)
            if (managed) putJsonObject("agentOptions") {}
        }
    }
}

@Serializable
data class ProviderOptions(
    val provider: String = "kernel",
    val model: ProviderModel? = null,
    val effort: String? = model?.defaultEffort,
    val permission: String? = null,
    val defaultInput: List<String>? = null,
) {
    val modelName get() = model?.name
}

fun encodeProviderOptions(options: ProviderOptions?): String? = options?.let { wire.encodeToString(it) }

fun decodeProviderOptions(value: String?): ProviderOptions? = value?.takeIf { it.isNotBlank() }?.let { decode<ProviderOptions>(it) }

internal fun JsonObjectBuilder.putProviderOptions(newSession: Boolean, options: ProviderOptions?, attachments: List<Attachment>, side: Boolean = false) {
    if (!newSession && options != null) fail(INVALID_REQUEST)
    if (newSession) {
        val draft = options ?: ProviderOptions()
        if (draft.provider !in knownProviders || (draft.permission != null && draft.permission !in knownPermissions) ||
            (draft.model == null && draft.effort != null)) fail(INVALID_REQUEST)
        val kinds = draft.model?.input ?: draft.defaultInput
        if (kinds != null && attachments.any { (if (it.isImage) "image" else "file") !in kinds }) fail(INVALID_REQUEST)
        if (!side) put("providerKind", draft.provider)
    }
    put("modelSelection", options?.model?.selection(options.effort ?: options.model.defaultEffort) ?: JsonNull)
    put("userPermissionMode", options?.permission)
}

data class ProviderCatalog(
    val models: List<ProviderModel>,
    val permissions: List<String>,
    val defaultPermission: String?,
    val defaultInput: List<String>,
    internal val defaultModel: ProviderModel,
    internal val defaultEffort: String?,
)

data class ProviderSettings(
    val sessionId: String,
    val title: String,
    val provider: String,
    val agentId: String?,
    val catalog: ProviderCatalog,
    val selected: ProviderModel,
    val effort: String?,
    val permission: String?,
    internal val userId: String,
    internal val nodeId: String,
) {
    val effectivePermission get() = permission ?: catalog.defaultPermission
}

sealed interface ProviderChange {
    data class Model(val choice: ProviderModel, val effort: String?) : ProviderChange
    data class Permission(val mode: String?) : ProviderChange {
        fun requiresConfirmation(current: String?) = when (mode) {
            "askForApproval" -> false
            "approveForMe" -> current != "fullAccess"
            else -> true
        }
    }
}

interface ProviderGateway {
    suspend fun providers(): List<String> = fail(UNAVAILABLE)
    suspend fun providerCatalog(
        provider: String,
        agentId: String? = null,
        refresh: Boolean = false,
        prewarm: String? = null,
    ): ProviderCatalog = fail(UNAVAILABLE)
    suspend fun leaveDraftPrewarm() {}
    suspend fun providerSettings(sessionId: String, provider: String, agentId: String? = null, refresh: Boolean = false): ProviderSettings = fail(UNAVAILABLE)
    suspend fun updateProviderSettings(
        expected: ProviderSettings, change: ProviderChange, confirmed: Boolean = false,
    ): ProviderSettings = fail(UNAVAILABLE)
}

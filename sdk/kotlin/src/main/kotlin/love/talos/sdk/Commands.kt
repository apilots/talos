package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

interface CommandsGateway {
    suspend fun suggestSkills(query: String): List<ComposerSkill> = fail(UNAVAILABLE)
    suspend fun changeContext(sessionId: String, projectId: String?, action: ContextAction): Unit = fail(UNAVAILABLE)
}

data class ComposerSkill(val name: String, val title: String, val summary: String, val scope: String)
enum class ContextAction { CLEAR, COMPACT }

@Serializable
private class SkillRows(val data: List<JsonObject>)

internal class ComputerCommands(private val http: Transport) : CommandsGateway {
    private val node get() = http.nodeId ?: fail(INVALID_REQUEST)

    override suspend fun suggestSkills(query: String): List<ComposerSkill> {
        val page = http.get("v1/skills/suggest", mapOf("limit" to "8", "nodeId" to node, "query" to query))
        return page.read<SkillRows>().data.take(8).map { skill(it) }
    }

    private fun skill(row: JsonObject): ComposerSkill {
        val name = row.required("name")
        if (name.any { it.isWhitespace() || it.isISOControl() }) fail()
        val title = (row["metadata"] as? JsonObject)?.string("display_name")?.trim().orEmpty()
        return ComposerSkill(name, title.ifBlank { name },
            row.string("short_description") ?: row.string("description").orEmpty(), row.required("scope"))
    }

    private fun path(id: String): String {
        if (!id.validComponent()) fail(INVALID_REQUEST)
        return "v1/sessions/${http.segment(id)}"
    }

    private fun checked(response: JsonObject, id: String, project: String?, receipt: Boolean = false): JsonObject {
        val row = response.obj("session")
        val owner = row.required("nodeId")
        if (row.required("userId") != http.userId || (owner != node && !(receipt && owner == "local")) ||
            row.required("id") != id || row.required("sessionKind") != "standard" ||
            (row["boundAgentId"] ?: JsonNull) != JsonNull ||
            (row["projectId"] ?: JsonNull) != JsonPrimitive(project)) fail(FORBIDDEN)
        return row
    }

    override suspend fun changeContext(sessionId: String, projectId: String?, action: ContextAction) {
        // A stale screen or changed project must never mutate a different session.
        val path = path(sessionId)
        checked(http.get(path, mapOf("passive" to "true")), sessionId, projectId)
        val result = checked(http.post("$path/${action.name.lowercase()}"), sessionId, projectId, receipt = true)
        // Context mutations return the Gateway-local alias. Confirm through the routed
        // read before reporting success, without replaying the mutation.
        if (result.required("nodeId") != node) {
            checked(http.get(path, mapOf("passive" to "true")), sessionId, projectId)
        }
    }
}

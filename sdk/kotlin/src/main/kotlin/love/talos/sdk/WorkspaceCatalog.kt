package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

enum class PluginKind { PLUGIN, SKILL, MCP }

@ConsistentCopyVisibility
data class WorkspacePlugin internal constructor(
    internal val userId: String, internal val nodeId: String, val id: String, val kind: PluginKind,
    val name: String, val summary: String, val detail: String, val enabled: Boolean?, internal val installId: String?,
) {
    val canToggle get() = installId != null && enabled != null && kind != PluginKind.SKILL
}

enum class MemoryKind { PREFERENCE, DECISION, FACT, TASK, EPISODE }
data class MemoryFilter(
    val query: String = "", val kind: MemoryKind? = null, val sinceAt: Long? = null, val untilAt: Long? = null,
)

@ConsistentCopyVisibility
data class WorkspaceMemory internal constructor(
    internal val userId: String, internal val nodeId: String, val id: String, val title: String,
    val text: String, val kind: MemoryKind, val importance: String, val sourceDate: String, val occurredAt: Long,
)

internal class WorkspaceCatalog(private val http: Transport) {
    private val node get() = http.nodeId ?: fail(INVALID_REQUEST)

    private fun checkOwner(userId: String, nodeId: String) {
        if (userId != http.userId || nodeId != node) fail(FORBIDDEN)
    }

    suspend fun pluginSkills(): List<PluginSkill> {
        val page = http.get("v1/skills", mapOf("nodeId" to node, "include_disabled" to "false"))
        val rows = page.rows("data")
        if (rows.isEmpty() && page.optionalRows("errors").isNotEmpty()) fail(UNAVAILABLE)
        return rows.filter { it.string("scope") == "plugin" && it["enabled"] == JsonPrimitive(true) }.map {
            val name = it.required("name")
            if (name.any { c -> c.isWhitespace() || c.isISOControl() }) fail()
            val item = skill(it)
            PluginSkill(name, item.name, item.summary)
        }.distinctBy { it.name }
    }

    suspend fun plugins(skills: Boolean): List<WorkspacePlugin> {
        val entries = if (skills) {
            val page = http.get("v1/skills", mapOf("nodeId" to node, "include_disabled" to "true"))
            val rows = page.rows("data")
            if (rows.isEmpty() && page.optionalRows("errors").isNotEmpty()) fail(UNAVAILABLE)
            rows.map { skill(it) }
        } else {
            val page = http.post("v1/plugin/list", buildJsonObject {
                put("nodeId", node)
                put("include_disabled", true)
            })
            val rows = page.rows("plugins").mapNotNull { installed(it) }
            if (rows.isEmpty() && page.optionalRows("warnings").isNotEmpty()) fail(UNAVAILABLE)
            rows
        }
        if (entries.distinctBy { it.id }.size != entries.size) fail()
        return entries
    }

    private fun skill(row: JsonObject, contents: String = "") = WorkspacePlugin(
        http.userId, node, row.required("path"), PluginKind.SKILL,
        (row["metadata"] as? JsonObject)?.string("display_name") ?: row.required("name"),
        row.string("short_description") ?: row.string("description") ?: fail(), contents, null, null,
    )

    private fun installed(row: JsonObject, documents: List<JsonObject> = emptyList()): WorkspacePlugin? {
        val status = row.obj("status")
        val installId = when (status.required("status")) {
            "installed", "update_available" -> status.required("install_id")
            "source_missing" -> null
            "not_installed", "conflict" -> return null
            else -> fail()
        }
        val enabled = (status["enabled"] as? JsonPrimitive)?.takeUnless { it.isString }?.booleanOrNull ?: fail()
        val metadata = row.obj("metadata")
        val definition = row.obj("definition")
        val kind = row.required("kind")
        if (definition.required("kind") != kind) fail()
        val detail = when (kind) {
            // Never surface server arguments, environment variables, URLs, headers or manifests.
            "mcp_server" -> when (definition.obj("plugin").obj("server").obj("transport").required("type")) {
                "stdio" -> "MCP · stdio"
                "streamable_http" -> "MCP · Streamable HTTP"
                else -> fail()
            }
            "skill", "package", "feature" -> documents.firstOrNull {
                it.required("role") != "manifest" && it.string("media_type") == "markdown"
            }?.string("contents") ?: metadata.string("description").orEmpty()
            else -> fail()
        }
        return WorkspacePlugin(http.userId, node, row.required("id"),
            if (kind == "mcp_server") PluginKind.MCP else PluginKind.PLUGIN,
            metadata.string("display_name") ?: metadata.required("name"),
            metadata.string("short_description") ?: metadata.string("description").orEmpty(), detail, enabled, installId)
    }

    suspend fun plugin(item: WorkspacePlugin): WorkspacePlugin {
        checkOwner(item.userId, item.nodeId)
        val current = if (item.kind == PluginKind.SKILL) {
            val doc = http.post("v1/skills/read", buildJsonObject {
                put("nodeId", node)
                putJsonObject("selector") { put("path", item.id) }
            }).obj("document")
            skill(doc.obj("summary"), doc.string("contents") ?: fail())
        } else {
            val response = http.post("v1/plugin/read", buildJsonObject {
                put("nodeId", node)
                put("plugin_id", item.id)
            })
            installed(response.obj("plugin"), response.rows("documents")) ?: fail()
        }
        if (item.id != current.id || item.kind != current.kind || item.installId != current.installId) fail()
        return current
    }

    suspend fun toggle(item: WorkspacePlugin): WorkspacePlugin {
        if (!item.canToggle) fail(INVALID_REQUEST)
        val current = plugin(item)
        if (current.enabled != item.enabled || current.name != item.name) fail(INVALID_REQUEST)
        val action = if (item.enabled == true) "disable" else "enable"
        val response = http.post("v1/plugin/$action", buildJsonObject {
            put("nodeId", node)
            put("install_id", item.installId)
        })
        val result = installed(response.obj("plugin")) ?: fail()
        if (result.id != item.id || result.kind != item.kind || result.installId != item.installId ||
            result.enabled == item.enabled) fail()
        return plugin(item).also { if (it.enabled != result.enabled) fail() }
    }

    suspend fun memories(filter: MemoryFilter, cursor: String?): WorkspacePage<WorkspaceMemory> {
        if (filter.sinceAt != null && filter.untilAt != null && filter.sinceAt > filter.untilAt) fail(INVALID_REQUEST)
        val response = http.get("v1/memory/entries", mapOf(
            "nodeId" to node, "limit" to "50", "cursor" to cursor,
            "query" to filter.query.trim().ifEmpty { null }, "kinds" to filter.kind?.name?.lowercase(),
            "sinceAt" to filter.sinceAt?.toString(), "untilAt" to filter.untilAt?.toString(),
        )).read<MemoryRows>()
        val next = response.nextCursor?.takeIf { it.isNotEmpty() }
        if (next != null && (next.isBlank() || next == cursor)) fail()
        return WorkspacePage(response.data.map { entry(it, it.preview ?: fail()) }, next)
    }

    private fun entry(row: MemoryRow, text: String): WorkspaceMemory {
        if (!row.memoryId.validComponent() || !row.source.date.validComponent() ||
            row.importance !in setOf("low", "normal", "high")) fail()
        val kind = MemoryKind.entries.singleOrNull { it.name.lowercase() == row.kind } ?: fail()
        return WorkspaceMemory(http.userId, node, row.memoryId, row.title, text, kind,
            row.importance, row.source.date, row.occurredAt)
    }

    suspend fun memory(item: WorkspaceMemory): WorkspaceMemory {
        checkOwner(item.userId, item.nodeId)
        val path = "v1/memory/entries/${http.segment(item.id)}"
        val row = http.get(path, mapOf("nodeId" to node)).obj("memory").read<MemoryRow>()
        if (row.memoryId != item.id) fail()
        return entry(row, row.body ?: fail())
    }

    suspend fun day(item: WorkspaceMemory): String {
        checkOwner(item.userId, item.nodeId)
        val path = "v1/memory/files/${http.segment(item.sourceDate)}"
        val file = http.get(path, mapOf("nodeId" to node)).obj("file")
        if (file.required("date") != item.sourceDate) fail()
        return file.string("content") ?: fail()
    }
}

private fun JsonObject.rows(field: String) = (this[field] as? JsonArray)?.map { it as? JsonObject ?: fail() } ?: fail()
private fun JsonObject.optionalRows(field: String) = (this[field] as? JsonArray).orEmpty()

@Serializable
private class MemoryRows(val data: List<MemoryRow>, val nextCursor: String? = null)

@Serializable
private class MemoryRow(
    val memoryId: String, val title: String, val preview: String? = null, val body: String? = null,
    val kind: String, val importance: String, val source: Source, val occurredAt: Long,
) {
    @Serializable class Source(val date: String)
}

package love.talos.sdk

import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*

data class AttachmentPage(val files: List<Attachment>, val nextCursor: String?)
enum class SessionFileCategory { PUBLISHED, UPLOADS }
data class SessionFilesPage(val items: List<SessionFileItem>, val nextCursor: String?)
data class SessionFileItem(
    val category: SessionFileCategory,
    val file: Attachment,
    val createdAt: Long,
    val title: String? = null,
)

private fun JsonObject.rows(): List<JsonObject> =
    (get("data") as? JsonArray)?.map { it as? JsonObject ?: fail() } ?: fail()

private fun JsonObject.nextCursor(cursor: String?): String? {
    if (this["nextCursor"] == null || this["nextCursor"] == JsonNull) return null
    return required("nextCursor").also { if (it == cursor) fail() }
}

// A project can also use personal files. A project-only query would omit them.
internal suspend fun Transport.listComputerFiles(projectId: String?, cursor: String?): AttachmentPage {
    if (projectId?.isBlank() == true || cursor?.isBlank() == true) fail(INVALID_REQUEST)
    val page = api.fileList(queryParams(
        "cursor" to cursor, "limit" to "100", "scope" to if (projectId == null) "personal" else null,
    ))
    val files = page.rows().mapNotNull { row ->
        val scope = row.obj("scope")
        if (scope.string("type") == "project" && scope.required("projectId") != projectId) null
        else row.asAttachment(projectId)
    }.distinctBy { it.id }
    return AttachmentPage(files, page.nextCursor(cursor))
}

internal suspend fun Transport.listSessionFiles(
    userId: String,
    category: SessionFileCategory,
    sessionId: String,
    projectId: String?,
    cursor: String?,
): SessionFilesPage {
    if (!sessionId.validComponent() || projectId?.isBlank() == true || cursor?.isBlank() == true) fail(INVALID_REQUEST)
    if (cursor == null) {
        val session = api.sessionGet(sessionParams(sessionId, passive = true)).obj("session")
        if (session.required("id") != sessionId || session.required("userId") != userId ||
            session.required("nodeId") != nodeId || (session["projectId"] ?: JsonNull) != JsonPrimitive(projectId) ||
            (session["boundAgentId"] ?: JsonNull) != JsonNull
        ) fail(FORBIDDEN)
    }
    val uploads = category == SessionFileCategory.UPLOADS
    val params = queryParams(
        "sessionId" to sessionId, "attachmentsOnly" to if (uploads) "true" else null,
        "cursor" to cursor, "limit" to "50",
    )
    val page = if (uploads) api.fileList(params) else api.artifactList(params)
    val items = page.rows().mapNotNull { row ->
        if (!uploads && (row.required("status") != "saved" || row["file"] !is JsonObject)) return@mapNotNull null
        val file = (if (uploads) row else row.obj("file")).asAttachment(projectId)
        val createdAt = row.requiredNumber("createdAt")
        if (createdAt > Long.MAX_VALUE / 1000) fail()
        SessionFileItem(category, file, createdAt, if (uploads) null else row.string("title"))
    }
    return SessionFilesPage(items, page.nextCursor(cursor))
}

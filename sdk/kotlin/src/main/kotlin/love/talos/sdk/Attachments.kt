package love.talos.sdk

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import java.util.Base64

@Serializable
data class Attachment(
    val id: String,
    val filename: String = id,
    val mimeType: String = "",
    val sizeBytes: Long = 0,
    val projectId: String? = null,
) {
    val isImage get() = mimeType.startsWith("image/", ignoreCase = true)
}

interface AttachmentGateway {
    suspend fun computerFiles(projectId: String?, cursor: String? = null): AttachmentPage = fail(UNAVAILABLE)
    suspend fun sessionFiles(
        category: SessionFileCategory,
        sessionId: String,
        projectId: String?,
        cursor: String? = null,
    ): SessionFilesPage = fail(UNAVAILABLE)
    suspend fun uploadAttachment(filename: String, data: ByteArray, projectId: String? = null): Attachment = fail(UNAVAILABLE)
    suspend fun attachment(fileId: String, projectId: String? = null): Attachment = fail(UNAVAILABLE)
    suspend fun loadAttachment(file: Attachment, projectId: String? = null): ByteArray = fail(UNAVAILABLE)
}

fun encodeAttachments(attachments: List<Attachment>): String = wire.encodeToString(attachments)

fun decodeAttachments(value: String?): List<Attachment> {
    if (value.isNullOrBlank()) return emptyList()
    return decode<List<Attachment>>(value).also { files ->
        if (files.any { !it.id.validComponent() || it.sizeBytes < 0 }) fail()
    }
}

internal fun String.validComponent() =
    isNotBlank() && this != "." && this != ".." && none { it == '/' || it == '\\' || it.isISOControl() }

internal fun JsonArrayBuilder.addAttachments(attachments: List<Attachment>) {
    for (file in attachments) {
        if (!file.id.validComponent()) fail(INVALID_REQUEST)
        addJsonObject {
            put("type", "file")
            put("fileId", file.id)
        }
    }
}

internal fun List<Block>.attachments(): List<Attachment> = mapNotNull { block ->
    if (block.type != "userContent") return@mapNotNull null
    val item = block.content.obj("data")
    if (item.string("type") != "file") return@mapNotNull null
    item.string("fileId")?.takeIf { it.validComponent() }?.let { Attachment(it) }
}.distinctBy { it.id }

internal class ComputerAttachments(private val http: Transport, private val userId: String) : AttachmentGateway {
    override suspend fun computerFiles(projectId: String?, cursor: String?) =
        http.listComputerFiles(projectId, cursor)

    override suspend fun sessionFiles(
        category: SessionFileCategory,
        sessionId: String,
        projectId: String?,
        cursor: String?,
    ) = http.listSessionFiles(userId, category, sessionId, projectId, cursor)

    override suspend fun uploadAttachment(filename: String, data: ByteArray, projectId: String?): Attachment {
        if (!filename.validComponent() || projectId?.isBlank() == true) fail(INVALID_REQUEST)
        val metadata = buildJsonObject {
            put("filename", filename)
            putJsonObject("scope") {
                put("type", if (projectId == null) "personal" else "project")
                if (projectId != null) put("projectId", projectId)
            }
            putJsonArray("tags") {}
            putJsonObject("metadata") {}
        }
        val file = http.upload(metadata, data).obj("file").asAttachment(projectId)
        if (file.projectId != projectId || file.sizeBytes != data.size.toLong()) fail()
        return file
    }

    override suspend fun attachment(fileId: String, projectId: String?): Attachment {
        if (!fileId.validComponent()) fail(INVALID_REQUEST)
        val file = http.get("v1/files/${http.segment(fileId)}").obj("file").asAttachment(projectId)
        if (file.id != fileId) fail()
        return file
    }

    override suspend fun loadAttachment(file: Attachment, projectId: String?): ByteArray = withContext(Dispatchers.IO) {
        val current = attachment(file.id, projectId)
        if (file.mimeType.isNotEmpty() && current != file) fail(FORBIDDEN)
        val descriptor = http.post("v1/file-previews", buildJsonObject {
            putJsonObject("source") {
                put("kind", "file")
                put("fileId", file.id)
                put("nodeId", http.nodeId ?: fail(INVALID_REQUEST))
            }
        })
        val preview = descriptor.required("previewId")
        try {
            readEntry(preview, descriptor, current)
        } finally {
            // Release the server-side preview even when a swipe cancels the reader.
            withContext(NonCancellable) {
                withTimeoutOrNull(5000) {
                    try {
                        http.post("v1/file-previews/close", buildJsonObject { put("previewId", preview) })
                    } catch (_: TalosException) {
                        // The lease also expires on the server.
                    }
                }
            }
        }
    }

    private suspend fun readEntry(preview: String, descriptor: JsonObject, file: Attachment): ByteArray {
        val path = descriptor.required("entryPath")
        if (path.split('/').any { !it.validComponent() }) fail()
        if (descriptor.requiredNumber("expiresAt") <= System.currentTimeMillis() / 1000) fail()
        val metadata = descriptor.obj("metadata")
        val size = metadata.requiredNumber("sizeBytes")
        if (metadata.required("mimeType") != file.mimeType || size != file.sizeBytes) fail()
        val mime = metadata.required("mimeType").substringBefore(';').lowercase()
        val max = when {
            mime.startsWith("image/") -> 8 * 1024 * 1024
            mime.startsWith("text/") || mime == "application/json" || mime == "application/xml" -> 512 * 1024
            mime in documentTypes -> 20 * 1024 * 1024
            else -> fail()
        }
        if (size > max) throw TalosException(INVALID_RESPONSE, "previewTooLarge")
        val bytes = ByteArray(size.toInt())
        var offset = 0
        while (offset < bytes.size) {
            val limit = minOf(bytes.size - offset, 1024 * 1024)
            val part = http.post("v1/file-previews/read", buildJsonObject {
                put("previewId", preview)
                put("resourcePath", path)
                put("offset", offset)
                put("limit", limit)
            })
            if (part.requiredNumber("offset") != offset.toLong() || part.obj("metadata") != metadata) fail()
            val chunk = try {
                Base64.getDecoder().decode(part.required("dataBase64"))
            } catch (_: IllegalArgumentException) {
                fail()
            }
            if (chunk.size !in 1..limit) fail()
            chunk.copyInto(bytes, offset)
            offset += chunk.size
        }
        return bytes
    }
}

private val documentTypes = setOf(
    "application/pdf",
    "application/msword",
    "application/vnd.ms-excel",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
)

internal fun JsonObject.requiredNumber(key: String): Long =
    (this[key] as? JsonPrimitive)?.takeUnless { it.isString }?.longOrNull?.takeIf { it >= 0 } ?: fail()

internal fun JsonObject.asAttachment(projectId: String?): Attachment {
    val scope = obj("scope")
    val project = when (scope.required("type")) {
        "personal" -> null
        "project" -> scope.required("projectId").also { if (it != projectId) fail(FORBIDDEN) }
        else -> fail()
    }
    val id = required("fileId")
    val name = required("originalFilename")
    if (!id.validComponent() || !name.validComponent()) fail()
    return Attachment(id, name, required("mimeType"), requiredNumber("sizeBytes"), project)
}

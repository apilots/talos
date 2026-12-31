package love.talos.sdk

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import love.talos.sdk.TalosException.Reason.*

data class SessionProject(
    val id: String,
    val name: String,
    val directory: String,
    val sessionCount: Int,
    val available: Boolean,
)

data class ProjectDirectory(val path: String, val parent: String?, val children: List<String>)

interface ProjectGateway {
    suspend fun allRecent(cursor: String? = null): SessionPage
    suspend fun projectSessions(projectId: String, cursor: String? = null): SessionPage
    suspend fun projects(): List<SessionProject>
    suspend fun directory(path: String? = null): ProjectDirectory
    suspend fun createProject(name: String, directory: String): SessionProject
    suspend fun renameProject(projectId: String, name: String): SessionProject
}

@Serializable
private class ProjectList(val projects: List<ProjectRow>)

@Serializable
private class ProjectRow(
    val nodeId: String,
    val project_id: String,
    val name: String,
    val directory: String,
    val session_count: Int,
    val status: Status? = null,
) {
    @Serializable class Status(val state: String)

    fun decode(computer: String): SessionProject {
        if (nodeId != computer) fail(FORBIDDEN)
        if (project_id.isBlank() || session_count < 0) fail()
        val available = directory.isNotBlank() && (status == null || status.state == "available")
        return SessionProject(project_id, name, directory, session_count, available)
    }
}

@Serializable
private class DirectoryResponse(
    val path: String,
    val readable: Boolean,
    val parent: String? = null,
    val entries: List<Entry> = emptyList(),
) {
    @Serializable class Entry(val path: String, val readable: Boolean, val hidden: Boolean)
}

internal class Projects(private val http: Transport, private val nodeId: String) {
    suspend fun list(): List<SessionProject> {
        val rows = http.api.projectList(queryParams("nodeId" to nodeId)).read<ProjectList>().projects
        val ids = mutableSetOf<String>()
        return rows.map {
            if (!ids.add(it.project_id)) fail()
            it.decode(nodeId)
        }
    }

    suspend fun directory(path: String?): ProjectDirectory {
        if (path != null && path.isBlank()) fail(INVALID_REQUEST)
        val response = http.api.fsDirectoryRead(queryParams("nodeId" to nodeId, "path" to path))
        val folder = response.obj("directory").read<DirectoryResponse>()
        if (!folder.readable) fail(FORBIDDEN)
        if (folder.path.isBlank()) fail()
        val children = folder.entries.filter { it.readable && !it.hidden && it.path.isNotBlank() && it.path != folder.path }
        return ProjectDirectory(folder.path, folder.parent?.takeIf { it.isNotBlank() && it != folder.path },
            children.map { it.path }.distinct())
    }

    suspend fun create(name: String, directory: String): SessionProject {
        if (name.isBlank() || directory.isBlank()) fail(INVALID_REQUEST)
        val body = buildJsonObject {
            put("nodeId", nodeId)
            put("name", name)
            put("directory", directory)
        }
        val result = http.api.projectCreate(body).obj("project").read<ProjectRow>().decode(nodeId)
        if (result.directory != directory) fail()
        return result
    }

    suspend fun rename(id: String, name: String): SessionProject {
        if (id.isBlank() || id == "." || id == ".." || name.isBlank()) fail(INVALID_REQUEST)
        val body = buildJsonObject {
            put("project_id", id)
            put("name", name)
        }
        val result = http.api.projectPatch(body).obj("project").read<ProjectRow>().decode(nodeId)
        if (result.id != id) fail()
        return result
    }
}

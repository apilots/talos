package love.talos.home

import love.talos.sdk.ProjectDirectory
import love.talos.sdk.SessionProject

data class ProjectState(
    val rows: List<SessionProject> = emptyList(),
    val searching: Boolean = false,
    val catalog: Boolean = false,
    val opened: SessionProject? = null,
    val loading: Boolean = false,
    val failed: Boolean = false,
    val editor: ProjectEdit? = null,
) {
    val canEdit get() = !loading && !failed && editor?.saving != true
}

data class ProjectEdit(
    val original: SessionProject?,
    val saving: Boolean = false,
    val error: ProjectError? = null,
)

enum class ProjectError { DIRECTORY, DUPLICATE, UNCONFIRMED }

interface ProjectActions {
    fun searchAllChats()
    fun showProjects()
    fun openProject(project: SessionProject)
    fun leaveProject()
    fun editProject(project: SessionProject?)
    fun cancelEdit()
    fun saveProject(name: String, path: String)
    suspend fun browse(path: String?): ProjectDirectory?
}

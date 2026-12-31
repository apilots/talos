package love.talos.android

import androidx.compose.runtime.*
import love.talos.sessions.WorkspaceTool

internal enum class Section { HOME, ACCOUNT, SETTINGS, CONNECTION, WORKSPACE }

internal sealed interface Choose {
    data object Directory : Choose
    data object Chat : Choose
    data class Tool(val tool: WorkspaceTool) : Choose
}

/** Keep the originating tab when a tool opens on another Computer. */
internal class SessionRoutes(root: String) {
    var selected by mutableStateOf(root)
    var combined by mutableStateOf(false)
    var section by mutableStateOf(Section.HOME)
    var teamTab by mutableStateOf(false)
    var teamQuery by mutableStateOf<String?>(null)
    var tool by mutableStateOf<WorkspaceTool?>(null)
        private set
    var choice by mutableStateOf<Choose?>(null)
        private set
    var requested by mutableStateOf<String?>(null)
        private set

    fun home() {
        tool = null
        section = Section.HOME
    }

    fun choose(action: Choose?) {
        choice = action
        requested = null
    }

    fun selectTool(owner: Workspace, item: WorkspaceTool) {
        home()
        when {
            item == WorkspaceTool.DEVICES -> choose(Choose.Directory)
            combined -> choose(Choose.Tool(item))
            else -> openTool(owner, item)
        }
    }

    private fun openTool(owner: Workspace, item: WorkspaceTool) {
        if (item == WorkspaceTool.PROJECTS) owner.showProjects()
        else {
            tool = item
            section = Section.WORKSPACE
        }
    }

    fun request(id: String) {
        if (choice != null) requested = id
    }

    fun cancelRequest(id: String) {
        if (requested == id) requested = null
    }

    fun connected(peer: Workspace) {
        val action = choice ?: return
        if (requested != peer.computer.id) return
        choose(null)
        selected = peer.computer.id
        when (action) {
            Choose.Directory -> {
                combined = false
                teamQuery = null
            }
            Choose.Chat -> peer.open()
            is Choose.Tool -> openTool(peer, action.tool)
        }
    }
}

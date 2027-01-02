package love.talos.sessions

import androidx.compose.runtime.*
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import love.talos.sdk.*

internal class CommandsContext(
    val gateway: Gateway,
    val sessionId: String?,
    val provider: String,
    val snapshot: Snapshot?,
    val canManage: Boolean,
    val refresh: () -> Unit,
    val onModel: (() -> Unit)? = null,
    val projectId: String? = null,
    val sides: SideControls? = null,
    val side: Boolean = false,
)

internal data class CommandsTrigger(val slash: Boolean, val start: Int, val end: Int, val query: String) {
    fun replace(text: String, skill: String?): TextFieldValue {
        val replacement = if (skill == null) "" else "$" + skill + if (end == text.length) " " else ""
        return TextFieldValue(text.replaceRange(start, end, replacement), TextRange(start + replacement.length))
    }

    companion object {
        private fun Char.isQuery() = this in 'a'..'z' || this in 'A'..'Z' || this in '0'..'9' || this in "_.-"

        // Both Compose selections and String indices use UTF-16 code units.
        fun active(value: TextFieldValue): CommandsTrigger? {
            if (!value.selection.collapsed || value.composition != null) return null
            val text = value.text
            val cursor = value.selection.start
            if (text.getOrNull(cursor)?.isQuery() == true) return null
            var marker = cursor - 1
            while (marker >= 0 && text[marker].isQuery()) marker--
            if (marker < 0 || text[marker] !in "/$") return null
            val slash = text[marker] == '/'
            val previous = text.getOrNull(marker - 1)
            if (previous != null && !previous.isWhitespace() && previous != '\uFEFF' &&
                (slash || previous !in "([{\"'，。！？：；")) return null
            return CommandsTrigger(slash, marker, cursor, text.substring(marker + 1, cursor))
        }
    }
}

internal enum class ComposerCommand(val label: Int) {
    SIDE(R.string.side_title), COMPACT(R.string.commands_compact), CLEAR(R.string.commands_clear), STATUS(R.string.commands_status),
    MODEL(R.string.commands_model), GOAL(R.string.commands_goal), LOOP(R.string.commands_loop)
}

internal class CommandsFeedback {
    var response by mutableIntStateOf(0)
    var confirming by mutableStateOf(false)
    var status by mutableStateOf<SessionActionState?>(null)
    var busy by mutableStateOf(false)
    var plugins by mutableStateOf(false)
}

internal class CommandsState(
    val context: CommandsContext?,
    val input: TextFieldValue,
    val feedback: CommandsFeedback,
    val trigger: CommandsTrigger?,
    val commands: List<ComposerCommand>,
    val dismiss: () -> Unit,
    private val scope: CoroutineScope,
    private val onMode: (Mode?) -> Unit,
    private val replace: (TextFieldValue) -> Unit,
) {
    val busy get() = feedback.busy

    fun submit(): Boolean {
        if (busy) return true
        sideQuestion(input.text)?.let { question ->
            context?.sides?.takeIf { it.enabled }?.open?.invoke(null, question)
            return true
        }
        val command = commands.firstOrNull { input.text.equals("/" + it.name, ignoreCase = true) } ?: return false
        choose(command)
        return true
    }

    fun choose(command: ComposerCommand) {
        if (busy || trigger == null || command !in commands) return
        if (command != ComposerCommand.SIDE) replace(trigger.replace(input.text, null))
        feedback.response = 0
        when (command) {
            ComposerCommand.SIDE -> context?.sides?.open?.invoke(null, input.text.drop(trigger.end).trim())
            ComposerCommand.GOAL -> onMode(Mode.GOAL)
            ComposerCommand.LOOP -> onMode(Mode.LOOP)
            ComposerCommand.MODEL -> context?.onModel?.invoke()
            ComposerCommand.CLEAR -> feedback.confirming = true
            ComposerCommand.COMPACT -> change(ContextAction.COMPACT)
            ComposerCommand.STATUS -> {
                feedback.status = null
                feedback.response = R.string.commands_status
            }
        }
    }

    fun choose(skill: ComposerSkill) {
        if (!busy && trigger != null) replace(trigger.replace(input.text, skill.name))
    }

    fun insertPlugin(skill: String) {
        if (busy || input.composition != null) return
        replace(insertPlugin(input, skill))
        feedback.plugins = false
    }

    fun change(action: ContextAction) {
        feedback.confirming = false
        val id = context?.sessionId ?: return
        if (!context.canManage || busy) return
        val clear = action == ContextAction.CLEAR
        feedback.busy = true
        feedback.response = if (clear) R.string.commands_clearing else R.string.commands_compacting
        scope.launch {
            try {
                context.gateway.changeContext(id, context.projectId, action)
                feedback.response = if (clear) R.string.commands_clear_done else R.string.commands_compact_done
            } catch (_: TalosException) {
                feedback.response = R.string.commands_failed
            } finally {
                feedback.busy = false
            }
            ensureActive()
            context.refresh()
        }
    }
}

@Composable
internal fun rememberCommands(
    context: CommandsContext?, value: TextFieldValue, editable: Boolean, modes: ModeSnapshot?,
    onMode: (Mode?) -> Unit, replace: (TextFieldValue) -> Unit,
): CommandsState = key(context?.gateway, context?.sessionId, context?.projectId) {
    val feedback = remember { CommandsFeedback() }
    val query = if (editable && context != null && !feedback.busy) CommandsTrigger.active(value) else null
    var dismissed by remember(query) { mutableStateOf(false) }
    val trigger = query?.takeUnless { dismissed }
    val commands = if (trigger?.slash != true || context == null) emptyList() else ComposerCommand.entries.filter {
        it.name.startsWith(trigger.query, ignoreCase = true) && when (it) {
            ComposerCommand.SIDE -> context.sides?.enabled == true && trigger.start == 0 &&
                value.text.getOrNull(trigger.end)?.isWhitespace() != false
            ComposerCommand.GOAL -> !context.side && (modes?.canStart(Mode.GOAL) ?: (context.sessionId == null))
            ComposerCommand.LOOP -> !context.side && (modes?.canStart(Mode.LOOP) ?: (context.sessionId == null))
            ComposerCommand.MODEL -> context.onModel != null
            else -> context.canManage && context.sessionId != null
        }
    }
    CommandsState(context, value, feedback, trigger, commands, { dismissed = true }, rememberCoroutineScope(), onMode, replace)
}

package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.GppGood
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.*
import love.talos.ui.TalosColors

@Composable
internal fun ApprovalCard(
    action: PendingAction, submitting: Boolean, unconfirmed: Boolean,
    respond: (PendingAction, Answer) -> Unit,
) = key(action) {
    Column(
        Modifier.fillMaxWidth().heightIn(max = 330.dp).background(TalosColors.panel, RoundedCornerShape(19.dp))
            .verticalScroll(rememberScrollState()).padding(15.dp),
        verticalArrangement = Arrangement.spacedBy(9.dp),
    ) {
        if (unconfirmed) Text(stringResource(R.string.approval_unconfirmed), Modifier.status(),
            fontSize = 13.sp, color = TalosColors.gold)
        when (val request = action.request) {
            is ActionRequest.Sandbox -> SandboxCard(request, submitting) { respond(action, Answer.Decide(it)) }
            is ActionRequest.Prompt -> PromptCard(action, request, submitting) { respond(action, it) }
        }
    }
}

@Composable
private fun Heading(text: String) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(7.dp)) {
        Icon(Icons.Outlined.GppGood, null, Modifier.size(19.dp), tint = TalosColors.gold)
        Text(text, fontWeight = FontWeight.SemiBold, fontSize = 16.sp, color = TalosColors.ink)
    }
}

@Composable
private fun SandboxCard(request: ActionRequest.Sandbox, submitting: Boolean, decide: (Decision) -> Unit) {
    val title = when (request.kind) {
        ScopeKind.COMMAND -> when (request.reason) {
            ApprovalReason.BYPASS -> R.string.approval_bypass
            ApprovalReason.RISKY -> R.string.approval_risky
            else -> R.string.approval_command
        }
        ScopeKind.NETWORK -> R.string.approval_network
        ScopeKind.READ -> R.string.approval_read
        ScopeKind.WRITE -> R.string.approval_write
        ScopeKind.SEND -> R.string.approval_send
        ScopeKind.FORWARD -> R.string.approval_forward
    }
    Heading(stringResource(title))
    request.risk?.takeIf { it.isNotBlank() }?.let { Text(it, color = TalosColors.gold, fontSize = 14.sp) }
    Text(request.content, fontFamily = FontFamily.Monospace, fontSize = 14.sp, lineHeight = 20.sp)
    request.directory?.let { Text(it, fontSize = 12.sp, color = TalosColors.muted) }
    var confirming by remember { mutableStateOf<Decision?>(null) }
    val decision = confirming
    if (submitting) {
        ProgressLabel(stringResource(R.string.approval_submitting))
        return
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (decision != null) {
            if (decision != Decision.ALLOW) ActionButton(R.string.chat_back) { confirming = null }
            ActionButton(decision.label(true), primary = true) {
                confirming = null
                decide(decision)
            }
            if (decision == Decision.ALLOW) ActionButton(R.string.chat_back) { confirming = null }
        } else {
            val decline = if (Decision.DENY in request.decisions) Decision.DENY else Decision.CANCEL
            if (decline in request.decisions) ActionButton(decline.label(false)) { confirming = decline }
            if (Decision.ALLOW in request.decisions) ActionButton(R.string.approval_allow, primary = true) {
                confirming = Decision.ALLOW
            }
        }
    }
}

private fun Decision.label(confirm: Boolean) = when (this) {
    Decision.ALLOW -> if (confirm) R.string.approval_yes else R.string.approval_allow
    Decision.DENY -> if (confirm) R.string.approval_no else R.string.approval_deny
    Decision.CANCEL -> if (confirm) R.string.approval_confirm_cancel else R.string.approval_cancel
}

@Composable
private fun RowScope.ActionButton(label: Int, primary: Boolean = false, click: () -> Unit) {
    Button(onClick = click, modifier = Modifier.weight(1f).heightIn(min = 46.dp),
        contentPadding = PaddingValues(horizontal = 6.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = if (primary) TalosColors.ink else TalosColors.light,
            contentColor = if (primary) TalosColors.base else TalosColors.ink,
        )) { Text(stringResource(label), fontWeight = FontWeight.SemiBold) }
}

@Composable
private fun PromptCard(action: PendingAction, request: ActionRequest.Prompt, submitting: Boolean, reply: (Answer) -> Unit) {
    var answer by remember { mutableStateOf<Answer?>(null) }
    Heading(request.title.ifBlank { stringResource(R.string.approval_question) })
    if (request.detail.isNotBlank()) Text(request.detail, fontSize = 14.sp)
    for (option in request.options) {
        val value = Answer.Select(option.id)
        val detail = if (!request.permission) option.detail else when (option.detail) {
            "allowOnce" -> stringResource(R.string.approval_allow)
            "allowAlways" -> stringResource(R.string.approval_always)
            "rejectOnce" -> stringResource(R.string.approval_deny)
            "rejectAlways" -> stringResource(R.string.approval_never)
            else -> ""
        }
        Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).selectable(answer == value, enabled = !submitting) {
            answer = value
        }, verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(option.label)
                if (detail.isNotBlank()) Text(detail, fontSize = 13.sp, color = TalosColors.muted)
            }
            RadioButton(selected = answer == value, onClick = null)
        }
    }
    if (request.permission) {
        Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).selectable(answer == Answer.Cancel, enabled = !submitting) {
            answer = Answer.Cancel
        }, verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.approval_cancel), Modifier.weight(1f))
            RadioButton(selected = answer == Answer.Cancel, onClick = null)
        }
    } else {
        val text = (answer as? Answer.Text)?.text.orEmpty()
        OutlinedTextField(value = text, onValueChange = { answer = Answer.Text(it) }, maxLines = 4,
            modifier = Modifier.fillMaxWidth(), enabled = !submitting, isError = text.toByteArray().size > 4096,
            placeholder = { Text(stringResource(R.string.approval_answer)) })
    }
    Button(onClick = { answer?.let(reply) }, modifier = Modifier.fillMaxWidth(),
        enabled = !submitting && answer?.let(action::allows) == true) {
        Text(stringResource(if (submitting) R.string.approval_submitting else R.string.approval_submit))
    }
}

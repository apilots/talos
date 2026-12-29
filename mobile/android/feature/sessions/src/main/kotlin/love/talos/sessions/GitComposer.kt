package love.talos.sessions

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.CallSplit
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import love.talos.sdk.*
import love.talos.ui.TalosColors

internal class GitSelection(val checkout: GitCheckout, val placement: GitPlacement?) {
    val worktree = placement is GitPlacement.Worktree
    val ref = when (placement) {
        is GitPlacement.Checkout -> "refs/heads/" + placement.name
        is GitPlacement.Branch -> placement.baseRef
        is GitPlacement.Worktree -> placement.baseRef
        null -> null
    } ?: checkout.currentBranch
    private val branch = checkout.branches.firstOrNull { it.fullRef == ref }
    val label = (placement as? GitPlacement.Branch)?.name ?: branch?.name ?: ref ?: "HEAD"

    private fun local(item: GitBranch?) = item?.takeIf { it.local && it.fullRef != checkout.currentBranch }
        ?.let { GitPlacement.Checkout(it.name) }

    fun toggle(): GitPlacement? = if (worktree) local(branch)
        else GitPlacement.Worktree(ref?.takeUnless { it == checkout.currentBranch })

    fun select(item: GitBranch?): GitPlacement? = if (worktree) GitPlacement.Worktree(item?.fullRef) else local(item)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun GitComposer(
    gateway: Gateway,
    projectId: String,
    placement: GitPlacement?,
    enabled: Boolean,
    onPlacement: (GitPlacement?) -> Unit,
) = key(gateway, projectId) {
    var checkout by remember { mutableStateOf<GitCheckout?>(null) }
    var failed by remember { mutableStateOf(false) }
    var revision by remember { mutableIntStateOf(0) }
    var open by remember { mutableStateOf(false) }
    LaunchedEffect(revision) {
        try {
            checkout = gateway.projectCheckout(projectId)
            failed = false
        } catch (_: TalosException) {
            failed = true
        }
    }
    val selection = checkout?.let { GitSelection(it, placement) }
    if (selection != null || placement != null || failed) {
        TextButton({ open = true }, enabled = enabled) {
            val icon = when {
                selection == null -> Icons.Default.Warning
                selection.worktree -> Icons.Default.AccountTree
                else -> Icons.AutoMirrored.Filled.CallSplit
            }
            Icon(icon, stringResource(R.string.git_settings), Modifier.size(18.dp))
            Text(selection?.label ?: stringResource(R.string.git_settings), Modifier.widthIn(max = 100.dp),
                maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
    if (open && enabled) {
        ModalBottomSheet({ open = false }, containerColor = TalosColors.panel,
            sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
            Column(Modifier.fillMaxWidth().padding(horizontal = 18.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(R.string.git_settings), style = MaterialTheme.typography.titleLarge)
                if (selection == null) {
                    Text(stringResource(R.string.git_unknown))
                    TextButton({ revision++; open = false }) { Text(stringResource(R.string.chat_retry)) }
                    if (placement != null) TextButton({ onPlacement(null); open = false }) {
                        Text(stringResource(R.string.git_directory))
                    }
                } else {
                    GitOptions(selection, onPlacement) { open = false }
                }
            }
        }
    }
}

@Composable
private fun GitOptions(selection: GitSelection, change: (GitPlacement?) -> Unit, dismiss: () -> Unit) {
    var query by remember { mutableStateOf("") }
    var naming by remember { mutableStateOf(false) }
    var name by remember { mutableStateOf((selection.placement as? GitPlacement.Branch)?.name.orEmpty()) }
    val checkout = selection.checkout
    Text(checkout.checkoutRoot, color = TalosColors.muted, style = MaterialTheme.typography.bodySmall)
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(stringResource(R.string.git_create), Modifier.weight(1f))
        Switch(selection.worktree, { change(selection.toggle()) })
    }
    if (!selection.worktree) TextButton({ naming = true }) { Text(stringResource(R.string.git_new)) }
    if (naming) AlertDialog(onDismissRequest = { naming = false },
        title = { Text(stringResource(R.string.git_new)) },
        text = {
            Column {
                Text(selection.ref ?: "HEAD")
                OutlinedTextField(name, { name = it }, singleLine = true, label = { Text(stringResource(R.string.git_name)) })
            }
        },
        dismissButton = { TextButton({ naming = false }) { Text(stringResource(R.string.workspace_cancel)) } },
        confirmButton = {
            TextButton({ change(GitPlacement.Branch(name.trim(), selection.ref)); dismiss() }, enabled = name.isNotBlank()) {
                Text(stringResource(R.string.git_choose))
            }
        })
    OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth(), singleLine = true,
        placeholder = { Text(stringResource(R.string.git_search)) })
    val branches = checkout.branches.filter { (selection.worktree || it.local) && it.name.contains(query.trim(), true) }
    LazyColumn(Modifier.fillMaxWidth(), contentPadding = PaddingValues(bottom = 20.dp)) {
        if (checkout.currentBranch == null && query.isBlank()) item {
            TextButton({ change(selection.select(null)); dismiss() }) { Text(stringResource(R.string.git_directory)) }
        }
        if (branches.isEmpty()) item { Text(stringResource(R.string.workspace_empty)) }
        items(branches, key = { it.fullRef }) { branch ->
            Row(Modifier.fillMaxWidth().clickable { change(selection.select(branch)); dismiss() }.heightIn(min = 50.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Text(branch.name, Modifier.weight(1f))
                if (selection.ref == branch.fullRef) Icon(Icons.Default.Check, stringResource(R.string.git_choose))
            }
        }
    }
}

package love.talos.sessions

import android.text.format.Formatter
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.Image
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import love.talos.ui.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.ensureActive
import love.talos.sdk.Attachment
import love.talos.sdk.AttachmentPage
import love.talos.ui.TalosColors

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ComputerFilesSheet(
    files: suspend (String?) -> AttachmentPage,
    onAttach: (Attachment) -> Unit,
    onDismiss: () -> Unit,
) {
    val available = remember { mutableStateListOf<Attachment>() }
    val ids = remember { mutableSetOf<String>() }
    val cursors = remember { mutableSetOf<String>() }
    var cursor by remember { mutableStateOf<String?>(null) }
    var loading by remember { mutableStateOf(true) }
    var failed by remember { mutableStateOf(false) }
    var selected by remember { mutableStateOf(false) }
    LaunchedEffect(loading) {
        if (!loading) return@LaunchedEffect
        failed = false
        try {
            // Filtering other projects can leave an entire server page empty.
            while (true) {
                val page = files(cursor)
                ensureActive()
                page.nextCursor?.let { check(it.isNotBlank() && cursors.add(it)) }
                val added = page.files.filter { ids.add(it.id) }
                available.addAll(added)
                cursor = page.nextCursor
                if (cursor == null || added.isNotEmpty()) break
            }
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            failed = true
        } finally {
            loading = false
        }
    }
    var query by remember { mutableStateOf("") }
    var kind by remember { mutableIntStateOf(0) }
    val visible = available.filter { it.matchesFile(query, kind) }
    val title = stringResource(R.string.attach_computer)
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = TalosColors.base) {
        Column(Modifier.fillMaxWidth().fillMaxHeight(.8f).padding(horizontal = 18.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                IconButton(onClick = onDismiss) { Icon(Icons.Default.Close, stringResource(R.string.attach_close)) }
            }
            FileSearch(query, { query = it }, kind) { kind = it }
            LazyColumn(Modifier.weight(1f).fillMaxWidth(), contentPadding = PaddingValues(vertical = 12.dp)) {
                items(visible, key = { it.id }) { file ->
                    ListItem(
                        modifier = Modifier.clickable(enabled = !selected) {
                            if (!selected) {
                                selected = true
                                onAttach(file)
                                onDismiss()
                            }
                        },
                        colors = ListItemDefaults.colors(containerColor = TalosColors.base),
                        leadingContent = { Icon(if (file.isImage) Icons.Default.Image else Icons.Default.Description, null) },
                        headlineContent = { Text(file.filename, maxLines = 2, overflow = TextOverflow.Ellipsis) },
                        supportingContent = { Text(Formatter.formatShortFileSize(LocalContext.current, file.sizeBytes)) },
                    )
                }
                item {
                    Column(Modifier.fillMaxWidth().padding(vertical = 12.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        when {
                            loading -> CircularProgressIndicator()
                            failed -> {
                                Text(stringResource(R.string.session_files_error, title), color = TalosColors.muted)
                                TextButton(onClick = { loading = true }) { Text(stringResource(R.string.chat_retry)) }
                            }
                            cursor != null -> TextButton(onClick = { loading = true }) {
                                Text(stringResource(R.string.session_files_more))
                            }
                            visible.isEmpty() -> Text(stringResource(R.string.session_files_empty), color = TalosColors.muted)
                        }
                    }
                }
            }
        }
    }
}

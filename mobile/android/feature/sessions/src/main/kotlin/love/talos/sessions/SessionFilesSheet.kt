package love.talos.sessions

import android.text.format.DateUtils
import android.text.format.Formatter
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.ensureActive
import love.talos.sdk.Attachment
import love.talos.sdk.SessionFileCategory
import love.talos.sdk.SessionFileItem
import love.talos.sdk.SessionFilesPage
import love.talos.ui.TalosColors
import java.time.Instant
import java.time.ZoneId

internal class SessionFileGroup(val first: SessionFileItem, val showsTime: Boolean) {
    val files = mutableListOf(first.file)
}

internal fun groupSessionFiles(items: List<SessionFileItem>, zone: ZoneId): List<SessionFileGroup> {
    val groups = mutableListOf<SessionFileGroup>()
    val seen = mutableSetOf<String>()
    fun day(item: SessionFileItem) = Instant.ofEpochSecond(item.createdAt).atZone(zone).toLocalDate()
    for (item in items.sortedByDescending { it.createdAt }) {
        if (!seen.add(item.file.id)) continue
        val last = groups.lastOrNull()?.takeIf { it.first.category == item.category }
        if (item.file.isImage && last != null && last.first.file.isImage &&
            last.first.createdAt - item.createdAt < 300 && day(last.first) == day(item)
        ) {
            last.files.add(item.file)
        } else {
            groups.add(SessionFileGroup(item, last == null || last.first.createdAt / 60 != item.createdAt / 60))
        }
    }
    return groups
}

private class FileFeed(val category: SessionFileCategory) {
    val items = mutableStateListOf<SessionFileItem>()
    val seen = mutableSetOf<String>()
    var cursor by mutableStateOf<String?>(null)
    var failed by mutableStateOf(false)
    var loading by mutableStateOf(true)
    var revision by mutableIntStateOf(0)
    fun request() {
        loading = true
        failed = false
        revision++
    }
}

private val SessionFileCategory?.label get() = when (this) {
    SessionFileCategory.PUBLISHED -> R.string.session_files_published
    SessionFileCategory.UPLOADS -> R.string.session_files_uploads
    null -> R.string.session_files_all
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SessionFilesSheet(
    sessionFiles: suspend (SessionFileCategory, String?) -> SessionFilesPage,
    loadAttachment: suspend (Attachment) -> ByteArray,
    resolveAttachment: suspend (String) -> Attachment,
    onDismiss: () -> Unit,
) {
    var filter by remember { mutableStateOf<SessionFileCategory?>(null) }
    var refresh by remember { mutableIntStateOf(0) }
    val feeds = remember(refresh) { SessionFileCategory.entries.map { FileFeed(it) } }
    // Independent cursors keep uploads usable when the artifact service fails, and vice versa.
    for (feed in feeds) {
        LaunchedEffect(feed, feed.revision) {
            try {
                val page = sessionFiles(feed.category, feed.cursor)
                ensureActive()
                check(page.items.all { it.category == feed.category })
                page.nextCursor?.let { check(it.isNotBlank() && feed.seen.add(it)) }
                feed.items.addAll(page.items)
                feed.cursor = page.nextCursor
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                feed.failed = true
            } finally {
                feed.loading = false
            }
        }
    }
    val visible = feeds.filter { filter == null || it.category == filter }
    val groups = groupSessionFiles(visible.flatMap { it.items }, ZoneId.systemDefault())
    val context = LocalContext.current
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = TalosColors.base) {
        Column(Modifier.fillMaxWidth().fillMaxHeight(.92f).padding(horizontal = 18.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.session_files_title), Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                IconButton(onClick = { refresh++ }) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.session_files_refresh))
                }
                IconButton(onClick = onDismiss) { Icon(Icons.Default.Close, stringResource(R.string.attach_close)) }
            }
            SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                val filters = listOf(null) + SessionFileCategory.entries
                filters.forEachIndexed { index, choice ->
                    SegmentedButton(
                        selected = filter == choice,
                        onClick = { filter = choice },
                        shape = SegmentedButtonDefaults.itemShape(index, filters.size),
                    ) { Text(stringResource(choice.label), fontSize = 13.sp) }
                }
            }
            key(filter, refresh) {
                LazyColumn(Modifier.fillMaxWidth().weight(1f), contentPadding = PaddingValues(vertical = 18.dp),
                    verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    items(groups, key = { it.first.file.id }) { group ->
                        val item = group.first
                        Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                            if (group.showsTime) {
                                val date = DateUtils.formatDateTime(context, item.createdAt * 1000,
                                    DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME or DateUtils.FORMAT_ABBREV_MONTH)
                                val label = if (filter == null) stringResource(item.category.label) + " · " else ""
                                Text(label + date, color = TalosColors.muted, fontSize = 13.sp)
                            }
                            item.title?.takeUnless { it.isBlank() || it == item.file.filename }?.let { Text(it) }
                            MessageAttachments(group.files, loadAttachment, resolveAttachment)
                            if (!item.file.isImage) {
                                Text(Formatter.formatShortFileSize(context, item.file.sizeBytes), color = TalosColors.muted,
                                    fontSize = 12.sp)
                            }
                        }
                    }
                    item {
                        Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
                            val loading = visible.any { it.loading }
                            val more = visible.filter { !it.failed && it.cursor != null }
                            for (feed in visible.filter { it.failed }) {
                                Text(stringResource(R.string.session_files_error, stringResource(feed.category.label)))
                                TextButton(onClick = feed::request) { Text(stringResource(R.string.chat_retry)) }
                            }
                            when {
                                loading -> CircularProgressIndicator()
                                more.isNotEmpty() -> TextButton(onClick = { more.forEach { it.request() } }) {
                                    Text(stringResource(R.string.session_files_more))
                                }
                                groups.isEmpty() && visible.none { it.failed } ->
                                    Text(stringResource(R.string.session_files_empty), color = TalosColors.muted)
                            }
                        }
                    }
                }
            }
        }
    }
}

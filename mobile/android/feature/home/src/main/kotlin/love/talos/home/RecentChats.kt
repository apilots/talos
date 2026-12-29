package love.talos.home

import android.text.format.DateFormat
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.time.temporal.ChronoUnit
import love.talos.sdk.SessionSummary
import love.talos.ui.TalosColors

@Composable
internal fun RecentChats(
    sessions: List<SessionSummary>,
    loading: Boolean,
    failed: Boolean,
    hasMore: Boolean,
    filtered: Boolean,
    onRefresh: () -> Unit,
    onMore: () -> Unit,
    onOpen: (SessionSummary) -> Unit,
    projects: ProjectState,
    shortcuts: ProjectActions? = null,
    sources: List<HomeSource>? = null,
    query: String = "",
    filter: HomeFilter = HomeFilter.RECENT,
) {
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 84.dp)) {
        if (shortcuts != null) {
            item { ProjectShortcuts(projects, shortcuts, onRefresh) }
        }
        val local = HomeSource("", "", sessions, projects, loading, failed, hasMore, onRefresh, onMore, onOpen)
        for (source in sources ?: listOf(local)) {
            if (sources != null) item {
                Text(if (source.online) source.name else stringResource(R.string.home_offline, source.name),
                    Modifier.padding(horizontal = 22.dp, vertical = 12.dp), fontWeight = FontWeight.SemiBold)
            }
            if (!source.online) continue
            val visible = source.matches(query, filter)
            val (pinned, recent) = visible.partition { it.pinned == true }
            for ((heading, rows) in listOf(R.string.nav_pinned to pinned, filter.label to recent)) {
                if (rows.isEmpty() && (pinned.isNotEmpty() || heading == R.string.nav_pinned)) continue
                item {
                    Box(Modifier.heightIn(min = 44.dp).padding(horizontal = 22.dp), contentAlignment = Alignment.CenterStart) {
                        Text(stringResource(heading), Modifier.semantics { heading() }, fontSize = 15.sp,
                            fontWeight = FontWeight.Medium, color = TalosColors.muted)
                    }
                }
                items(rows, key = { "${source.id.length}:${source.id}:${it.id}" }) { session ->
                    val project = session.projectId?.let { id ->
                        source.projects.rows.find { it.id == id }?.name ?: stringResource(R.string.project_chat)
                    }
                    ChatRow(session, project) { source.open(session) }
                }
            }
            item {
                Column(
                    Modifier.fillMaxWidth().padding(horizontal = 22.dp, vertical = 14.dp)
                        .semantics { liveRegion = LiveRegionMode.Polite },
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    when {
                        source.loading -> {
                            CircularProgressIndicator(Modifier.size(20.dp), color = TalosColors.dim, strokeWidth = 2.dp)
                            Text(stringResource(R.string.home_loading), color = TalosColors.muted)
                        }
                        source.failed -> {
                            Text(stringResource(R.string.home_failed), color = TalosColors.muted)
                            TextButton(onClick = source.refresh) { Text(stringResource(R.string.home_retry)) }
                        }
                        else -> {
                            if (visible.isEmpty()) {
                                val resource = if (filtered) R.string.home_no_matches else R.string.home_empty
                                Text(stringResource(resource), color = TalosColors.muted, fontSize = 15.sp)
                            }
                            if (source.more) {
                                TextButton(onClick = source.next) { Text(stringResource(R.string.home_more)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ChatRow(session: SessionSummary, project: String?, onOpen: () -> Unit) {
    val chat = stringResource(R.string.home_chat)
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = onOpen)
            .heightIn(min = 74.dp).padding(horizontal = 22.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(session.title.ifBlank { chat }, color = TalosColors.ink, fontSize = 17.sp, lineHeight = 24.sp,
                fontWeight = FontWeight.Medium, letterSpacing = (-0.2).sp,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                if (session.waitingForInput) {
                    Text(stringResource(R.string.home_waiting), color = TalosColors.gold, fontSize = 13.sp)
                } else if (session.hasActiveTurn) {
                    CircularProgressIndicator(Modifier.size(11.dp).clearAndSetSemantics {},
                        color = TalosColors.blue, strokeWidth = 1.75.dp)
                    Text(stringResource(R.string.home_active), color = TalosColors.blue, fontSize = 13.sp, lineHeight = 20.sp)
                    Text("·", color = TalosColors.muted)
                } else {
                    Icon(Icons.Outlined.ChatBubbleOutline, null, Modifier.size(14.dp), tint = TalosColors.muted)
                }
                Text(project ?: chat, fontSize = 13.sp, lineHeight = 20.sp, color = TalosColors.muted,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        ActivityTime(session.lastActivity)
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null,
            Modifier.padding(top = 3.dp).size(18.dp), tint = TalosColors.muted)
    }
}

@Composable
private fun ActivityTime(epochMillis: Long) {
    val locale = LocalConfiguration.current.locales[0]
    val date = Instant.ofEpochMilli(epochMillis).atZone(ZoneId.systemDefault())
    val days = ChronoUnit.DAYS.between(date.toLocalDate(), LocalDate.now())
    val short = when (days) {
        0L -> date.format(DateTimeFormatter.ofPattern("HH:mm", locale))
        1L -> stringResource(R.string.home_yesterday)
        in 2L..6L -> date.format(DateTimeFormatter.ofPattern("EEE", locale))
        else -> date.format(DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(locale, "Md"), locale))
    }
    val full = date.format(DateTimeFormatter.ofLocalizedDateTime(FormatStyle.LONG, FormatStyle.SHORT).withLocale(locale))
    Text(short, Modifier.semantics { contentDescription = full }, color = TalosColors.muted,
        fontSize = 13.sp, lineHeight = 24.sp, maxLines = 1)
}

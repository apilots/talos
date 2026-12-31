package love.talos.home

import android.text.format.DateFormat
import androidx.compose.animation.core.*
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalConfiguration
import love.talos.ui.stringResource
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

internal class HomeSections(val state: HomeBrowseState, val projects: ProjectActions)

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
    home: HomeSections? = null,
    sources: List<HomeSource>? = null,
    query: String = "",
    filter: HomeFilter = HomeFilter.RECENT,
    onPreview: ((String?, SessionSummary) -> Unit)? = null,
    clearFilter: (() -> Unit)? = null,
) {
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 84.dp)) {
        val filteredHeader = filter != HomeFilter.RECENT && clearFilter != null
        if (filteredHeader) item {
            Row(Modifier.fillMaxWidth().padding(start = 22.dp, end = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(filter.label), Modifier.weight(1f).semantics { heading() },
                    fontSize = 15.sp, fontWeight = FontWeight.Medium, color = TalosColors.muted)
                TextButton(onClick = { clearFilter?.invoke() }) { Text(stringResource(R.string.home_clear_filter)) }
            }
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
            val groups = if (projects.opened != null && !projects.searching && sources == null) {
                projectGroups(recent, LocalDate.now(), ZoneId.systemDefault())
            } else listOf(filter.label to recent)
            for ((heading, rows) in listOf(R.string.nav_pinned to pinned) + groups) {
                val isPinned = heading == R.string.nav_pinned
                if (isPinned && rows.isEmpty()) continue
                if (home != null) {
                    val state = home.state
                    if (!isPinned) {
                        item("projects") {
                            SectionHeading(R.string.project_list, state.projectsOpen, { state.projectsOpen = it },
                                home.projects::showProjects)
                            if (state.projectsOpen) ProjectShortcuts(projects, home.projects, onRefresh)
                        }
                    }
                    val expanded = if (isPinned) state.pinnedOpen else state.recentOpen
                    item(heading) {
                        SectionHeading(heading, expanded, {
                            if (isPinned) state.pinnedOpen = it else state.recentOpen = it
                        })
                    }
                    if (!expanded) continue
                } else {
                    if (rows.isEmpty() && pinned.isNotEmpty()) continue
                    if (isPinned || !filteredHeader) item {
                        Box(Modifier.heightIn(min = 44.dp).padding(horizontal = 22.dp), contentAlignment = Alignment.CenterStart) {
                            Text(stringResource(heading), Modifier.semantics { heading() }, fontSize = 15.sp,
                                fontWeight = FontWeight.Medium, color = TalosColors.muted)
                        }
                    }
                }
                items(rows, key = { "${source.id.length}:${source.id}:${it.id}" }) { session ->
                    val project = session.projectId?.let { id ->
                        source.projects.rows.find { it.id == id }?.name ?: stringResource(R.string.project_chat)
                    }
                    val row = Modifier.fillMaxWidth().combinedClickable(
                        role = Role.Button,
                        onLongClick = onPreview?.let { preview -> { preview(source.id.ifEmpty { null }, session) } },
                        onClick = { source.open(session) },
                    )
                    if (home != null) CompactChatRow(session, project, row)
                    else ChatRow(session, project, projects.opened != null && !projects.searching, row)
                }
            }
            if (home?.state?.recentOpen == false && !source.failed) continue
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

internal fun projectGroups(rows: List<SessionSummary>, today: LocalDate, zone: ZoneId): List<Pair<Int, List<SessionSummary>>> {
    val byDay = rows.groupBy {
        when (Instant.ofEpochMilli(it.lastActivity).atZone(zone).toLocalDate()) {
            today -> R.string.project_today
            today.minusDays(1) -> R.string.home_yesterday
            else -> R.string.project_earlier
        }
    }
    return listOf(R.string.project_today, R.string.home_yesterday, R.string.project_earlier)
        .mapNotNull { label -> byDay[label]?.let { label to it } }
}

@Composable
private fun SectionHeading(title: Int, expanded: Boolean, toggle: (Boolean) -> Unit, showAll: (() -> Unit)? = null) {
    val state = stringResource(if (expanded) R.string.home_expanded else R.string.home_collapsed)
    Row(Modifier.fillMaxWidth().padding(horizontal = 22.dp), verticalAlignment = Alignment.CenterVertically) {
        Row(
            Modifier.weight(1f).heightIn(min = 48.dp).clickable(role = Role.Button) { toggle(!expanded) }
                .semantics { heading(); stateDescription = state },
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            Text(stringResource(title), fontWeight = FontWeight.SemiBold, fontSize = 17.sp)
            Icon(if (expanded) Icons.Default.KeyboardArrowDown else Icons.AutoMirrored.Filled.KeyboardArrowRight,
                null, Modifier.size(16.dp), tint = TalosColors.muted)
        }
        if (expanded && showAll != null) {
            Box(Modifier.heightIn(min = 48.dp).clickable(role = Role.Button, onClick = showAll),
                contentAlignment = Alignment.CenterEnd) {
                Text(stringResource(R.string.project_all), color = TalosColors.muted, fontSize = 14.sp)
            }
        }
    }
}

@Composable
private fun CompactChatRow(session: SessionSummary, project: String?, modifier: Modifier) {
    val fallback = project ?: stringResource(R.string.home_chat)
    Row(
        modifier
            .heightIn(min = 48.dp).padding(horizontal = 22.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(session.title.ifBlank { fallback }, Modifier.weight(1f), color = TalosColors.ink,
            fontSize = 17.sp, lineHeight = 24.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        when {
            session.waitingForInput -> Text(stringResource(R.string.home_waiting), color = TalosColors.gold, fontSize = 13.sp)
            session.hasActiveTurn -> SessionActivityRing()
            project != null -> Icon(Icons.Outlined.Folder, project, Modifier.size(17.dp), tint = TalosColors.muted)
        }
    }
}

@Composable
private fun SessionActivityRing(modifier: Modifier = Modifier) {
    val running = stringResource(R.string.home_active)
    val color = TalosColors.muted
    val rotation = rememberInfiniteTransition(label = "session").animateFloat(
        initialValue = 45f, targetValue = 405f, label = "rotation",
        animationSpec = infiniteRepeatable(tween(1600, easing = LinearEasing)),
    )
    Canvas(modifier.size(15.dp).semantics { contentDescription = running }.graphicsLayer { rotationZ = rotation.value }) {
        drawArc(color, 0f, 270f, useCenter = false, style = Stroke(2.dp.toPx(), cap = StrokeCap.Round))
    }
}

@Composable
private fun ChatRow(session: SessionSummary, project: String?, inProject: Boolean, modifier: Modifier) {
    val chat = stringResource(R.string.home_chat)
    Row(
        modifier
            .heightIn(min = if (inProject) 70.dp else 74.dp).padding(horizontal = 22.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(session.title.ifBlank { project ?: chat }, color = TalosColors.ink, fontSize = 17.sp, lineHeight = 24.sp,
                fontWeight = FontWeight.Medium, letterSpacing = (-0.2).sp,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (!inProject || session.waitingForInput) Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically,
            ) {
                if (session.waitingForInput) {
                    Text(stringResource(R.string.home_waiting), color = TalosColors.gold, fontSize = 13.sp)
                } else {
                    Icon(if (project == null) Icons.Outlined.ChatBubbleOutline else Icons.Outlined.Folder, null, Modifier.size(14.dp), tint = TalosColors.muted)
                }
                if (!inProject && session.waitingForInput) Text("·", color = TalosColors.muted)
                if (!inProject) Text(project ?: chat, fontSize = 13.sp, lineHeight = 20.sp, color = TalosColors.muted,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        ActivityTime(session.lastActivity)
        Box(Modifier.size(width = 18.dp, height = 24.dp), contentAlignment = Alignment.Center) {
            if (session.hasActiveTurn && !session.waitingForInput) {
                SessionActivityRing()
            } else {
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, Modifier.size(18.dp), tint = TalosColors.muted)
            }
        }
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

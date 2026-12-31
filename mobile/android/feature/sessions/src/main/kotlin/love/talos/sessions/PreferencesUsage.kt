package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalConfiguration
import love.talos.ui.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.ProfileUsage
import love.talos.sdk.UsageBucket
import love.talos.ui.TalosColors
import java.text.NumberFormat
import java.time.format.TextStyle

@Composable
private fun Long.formatted(): String = NumberFormat.getIntegerInstance(LocalConfiguration.current.locales[0]).format(this)

@Composable
internal fun UsageSummary(host: String, usage: PreferenceRead<ProfileUsage>, open: () -> Unit) {
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(22.dp)).background(TalosColors.panel)
        .clickable(onClick = open).padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.pref_summary, host), Modifier.weight(1f), color = TalosColors.muted)
            Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, stringResource(R.string.pref_usage))
        }
        usage.Render { profile ->
            val total = profile.total(false)
            if (total.tokens == null) Text(stringResource(R.string.pref_no_data), color = TalosColors.muted)
            else Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("${total.tokens?.formatted()} Tokens", fontSize = 22.sp, fontWeight = FontWeight.SemiBold)
                    if (total.partial) Text(stringResource(R.string.pref_partial), color = TalosColors.muted, fontSize = 12.sp)
                }
                if (LocalConfiguration.current.fontScale < 1.4f) {
                    Row(Modifier.width(94.dp), verticalAlignment = Alignment.Bottom,
                        horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        val days = profile.buckets(false)
                        val peak = days.maxOf { it.tokens ?: 0L }
                        days.forEach { day ->
                            Box(Modifier.weight(1f), contentAlignment = Alignment.BottomCenter) {
                                UsageBar(day, peak, selected = day == days.last(), compact = true)
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun UsageBar(day: UsageBucket, peak: Long, selected: Boolean, compact: Boolean) {
    val tokens = day.tokens
    val height = if (compact) 48.dp else 128.dp
    Column(Modifier.height(height + if (compact) 0.dp else 24.dp), horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Bottom) {
        if (tokens == null) Text("–", color = TalosColors.muted, fontSize = 12.sp)
        else {
            if (day.partial && !compact) Text("*", fontSize = 12.sp)
            Box(Modifier.width(if (compact) 10.dp else 26.dp)
                .height((height * (tokens.toFloat() / peak.coerceAtLeast(1))).coerceAtLeast(2.dp))
                .background(if (selected) TalosColors.mint else TalosColors.chartMuted, RoundedCornerShape(5.dp)))
        }
    }
}

@Composable
internal fun UsageChart(profile: ProfileUsage) {
    var weekly by remember { mutableStateOf(false) }
    var selected by remember(profile, weekly) { mutableStateOf<Int?>(null) }
    val buckets = profile.buckets(weekly)
    val total = profile.total(weekly)
    val current = selected?.let { buckets[it] } ?: total
    val locale = LocalConfiguration.current.locales[0]
    Row(Modifier.clip(CircleShape).background(TalosColors.panel).padding(3.dp)) {
        listOf(R.string.pref_daily, R.string.pref_weekly).forEachIndexed { index, label ->
            val checked = weekly == (index == 1)
            Box(Modifier.clip(CircleShape).background(if (checked) TalosColors.raised else TalosColors.panel)
                .selectable(checked) { weekly = index == 1 }.heightIn(min = 44.dp).padding(horizontal = 15.dp),
                contentAlignment = Alignment.Center) {
                Text(stringResource(label), color = if (checked) TalosColors.ink else TalosColors.muted)
            }
        }
    }
    Column(Modifier.fillMaxWidth().background(TalosColors.panel, RoundedCornerShape(22.dp)).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)) {
        val title = when {
            selected == null -> stringResource(if (weekly) R.string.pref_month else R.string.pref_week)
            weekly -> "${current.start} – ${current.end} · Tokens"
            else -> "${current.start} · Tokens"
        }
        Text(title, color = TalosColors.muted)
        val count = current.tokens
        if (count != null) Text(count.formatted(), fontWeight = FontWeight.SemiBold, fontSize = 30.sp)
        else Text(stringResource(R.string.pref_no_data), color = TalosColors.muted)
        if (count != null && current.partial) {
            Text(stringResource(R.string.pref_partial), color = TalosColors.muted, fontSize = 12.sp)
        }
        if (total.tokens != null) {
            val peak = buckets.maxOf { it.tokens ?: 0L }
            Row(Modifier.fillMaxWidth()) {
                buckets.forEachIndexed { index, day ->
                    val value = day.tokens?.let { "${it.formatted()} Tokens" } ?: stringResource(R.string.pref_no_data)
                    val range = if (weekly) "${day.start} – ${day.end}" else day.start.toString()
                    val coverage = if (day.tokens != null && day.partial) ", " + stringResource(R.string.pref_partial) else ""
                    Column(Modifier.weight(1f).selectable(selected == index) {
                        selected = if (selected == index) null else index
                    }.semantics { contentDescription = "$range, $value$coverage" },
                        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        UsageBar(day, peak, selected == null || selected == index, compact = false)
                        Text(if (weekly) "${day.start.monthValue}/${day.start.dayOfMonth}"
                            else day.start.dayOfWeek.getDisplayName(TextStyle.SHORT, locale),
                            color = if (selected == index) TalosColors.ink else TalosColors.muted, fontSize = 12.sp)
                    }
                }
            }
            if (total.partial) Text(stringResource(R.string.pref_legend), color = TalosColors.muted, fontSize = 12.sp)
        }
    }
    if (profile.models.isNotEmpty() || profile.cacheReads != null) {
        val colors = listOf(TalosColors.mint, TalosColors.blue, TalosColors.gold, TalosColors.green)
        Text(stringResource(R.string.pref_models), color = TalosColors.muted)
        profile.shares()?.let { shares ->
            Row(Modifier.fillMaxWidth().height(9.dp).clip(CircleShape)) {
                shares.forEachIndexed { index, share ->
                    if (share > 0f) Box(Modifier.fillMaxHeight().weight(share).background(colors[index % colors.size]))
                }
            }
        }
        profile.models.forEachIndexed { index, model ->
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Box(Modifier.size(9.dp).background(colors[index % colors.size], CircleShape))
                Column(Modifier.weight(1f)) {
                    Text(model.name)
                    Text(model.provider, fontSize = 12.sp, color = TalosColors.muted)
                }
                Text(model.tokens?.formatted() ?: "–")
            }
        }
        HorizontalDivider()
        Row {
            Text(stringResource(R.string.pref_cache), Modifier.weight(1f))
            Text(profile.cacheReads?.let { "${it.formatted()} Tokens" } ?: "–")
        }
    }
}

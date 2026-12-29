package love.talos.account

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.ui.TalosColors as Palette

@Composable
internal fun ColumnScope.ComputerDirectory(
    state: AccountState,
    onAction: (AccountAction) -> Unit,
    onLogout: () -> Unit,
) {
    val canChoose = !state.directoryError && state.computers.isNotEmpty()
    var adding by rememberSaveable(state.username, canChoose) { mutableStateOf(false) }
    var offlineId by rememberSaveable(state.username, canChoose) { mutableStateOf<String?>(null) }
    val offline = state.computers.firstOrNull { it.id == offlineId && !it.available }
    val closeHelp = {
        adding = false
        offlineId = null
    }
    val refresh = {
        closeHelp()
        onAction(AccountAction.Refresh)
    }
    BackHandler(enabled = canChoose && (adding || offline != null), onBack = closeHelp)
    if (canChoose && !adding && offline == null) {
        AccountHeader(state.username.orEmpty(), onLogout)
        Text(
            stringResource(R.string.account_choose),
            Modifier.fillMaxWidth().padding(top = 36.dp).semantics { heading() },
            fontSize = 29.sp, lineHeight = 42.sp, fontWeight = FontWeight.SemiBold,
            letterSpacing = (-0.6).sp, textAlign = TextAlign.Start,
        )
        Text(
            stringResource(R.string.account_choose_text), Modifier.fillMaxWidth().padding(top = 3.dp),
            textAlign = TextAlign.Start, color = Palette.muted, lineHeight = 25.sp,
        )
        Column(Modifier.padding(top = 28.dp).clip(RoundedCornerShape(22.dp)).background(Palette.panel)) {
            state.computers.forEachIndexed { index, computer ->
                key(computer.id) {
                    if (index > 0) {
                        HorizontalDivider(Modifier.padding(horizontal = 16.dp), color = Palette.line)
                    }
                    ComputerRow(computer, enabled = !state.refreshing) {
                        if (computer.available) onAction(AccountAction.Select(computer.id))
                        else offlineId = computer.id
                    }
                }
            }
        }
        Row(
            Modifier.padding(top = 10.dp).fillMaxWidth().heightIn(min = 48.dp)
                .clickable(role = Role.Button) { adding = true },
            horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(Icons.Outlined.Add, null, Modifier.size(18.dp), tint = Palette.dim)
            Text(stringResource(R.string.account_add), fontSize = 14.sp, color = Palette.dim)
        }
        Spacer(Modifier.height(44.dp))
        Spacer(Modifier.weight(1f))
        val actionLabel = stringResource(R.string.account_refresh)
        Row(
            Modifier.heightIn(min = 48.dp)
                .clickable(!state.refreshing, actionLabel, Role.Button, refresh),
            horizontalArrangement = Arrangement.spacedBy(7.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OnlineDot()
            Box(Modifier.weight(1f, fill = false)) { ServiceName(state.serviceName) }
            if (state.refreshing) Progress(R.string.account_refreshing)
            else Icon(Icons.Outlined.Refresh, actionLabel, Modifier.size(17.dp), tint = Palette.muted)
        }
    } else {
        Spacer(Modifier.height(30.dp))
        Spacer(Modifier.weight(1f))
        when {
            state.directoryError -> StartupHero(
                Icons.Outlined.CloudOff,
                stringResource(R.string.account_directory_error),
                stringResource(R.string.account_directory_text),
            )
            offline != null -> {
                StartupHero(
                    Icons.Outlined.DesktopMac,
                    stringResource(R.string.account_offline, offline.name),
                    stringResource(R.string.account_offline_text),
                )
                Steps(R.string.account_wake, R.string.account_desktop_check)
            }
            else -> {
                StartupHero(
                    Icons.Outlined.LaptopMac,
                    stringResource(if (adding) R.string.account_add else R.string.account_empty),
                    stringResource(R.string.account_steps),
                    Icons.Outlined.Add,
                )
                Steps(R.string.account_desktop_open, R.string.account_desktop_login)
            }
        }
        Spacer(Modifier.weight(1f))
        Spacer(Modifier.height(44.dp))
        if (state.refreshing) {
            Box(Modifier.height(53.dp), contentAlignment = Alignment.Center) { Progress(R.string.account_refreshing) }
        } else {
            PrimaryAction(if (offline != null) R.string.account_recheck else R.string.account_refresh, refresh)
        }
        Spacer(Modifier.height(5.dp))
        if (canChoose) StartupLink(R.string.account_other, onClick = closeHelp)
        else StartupLink(R.string.account_switch_login, onClick = onLogout)
        Row(
            Modifier.padding(top = 21.dp), horizontalArrangement = Arrangement.spacedBy(7.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (!state.directoryError) OnlineDot()
            ServiceName(state.serviceName)
        }
    }
}

@Composable
private fun AccountHeader(name: String, onLogout: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 52.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        love.talos.ui.AccountAvatar(name)
        Text(
            name, Modifier.weight(1f), fontSize = 16.sp, fontWeight = FontWeight.Medium,
            textAlign = TextAlign.Start, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        StartupLink(R.string.account_switch, onClick = onLogout)
    }
}

@Composable
private fun ComputerRow(computer: AccountComputer, enabled: Boolean, onClick: () -> Unit) {
    val laptop = listOf("laptop", "macbook", "笔记本").any { computer.name.contains(it, ignoreCase = true) }
    Row(
        Modifier.fillMaxWidth().heightIn(min = 79.dp)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(13.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            if (laptop) Icons.Outlined.LaptopMac else Icons.Outlined.DesktopMac, null,
            Modifier.size(42.dp).background(Palette.light, RoundedCornerShape(14.dp)).padding(10.dp),
            tint = Palette.dim,
        )
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(
                computer.name, textAlign = TextAlign.Start, fontSize = 16.5.sp,
                lineHeight = 24.sp, fontWeight = FontWeight.Medium, letterSpacing = (-0.2).sp,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                if (computer.available) OnlineDot()
                Text(
                    stringResource(if (computer.available) R.string.account_online else R.string.account_offline_help),
                    color = Palette.muted, fontSize = 13.5.sp, lineHeight = 20.sp, textAlign = TextAlign.Start,
                )
            }
        }
        Icon(Icons.AutoMirrored.Outlined.KeyboardArrowRight, null, Modifier.size(17.dp), tint = Palette.muted)
    }
}

@Composable
private fun OnlineDot() {
    Spacer(Modifier.size(7.dp).background(Palette.green, CircleShape))
}

@Composable
private fun Steps(first: Int, second: Int) {
    Column(
        Modifier.fillMaxWidth().padding(top = 37.dp, bottom = 9.dp),
        verticalArrangement = Arrangement.spacedBy(18.dp),
    ) {
        listOf(first, second).forEachIndexed { index, step ->
            Row(Modifier.semantics(mergeDescendants = true) {}, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Box(
                    Modifier.sizeIn(minWidth = 24.dp, minHeight = 24.dp).background(Palette.light, CircleShape),
                    contentAlignment = Alignment.Center,
                ) {
                    Text((index + 1).toString(), fontSize = 13.sp, color = Palette.dim, fontWeight = FontWeight.Medium)
                }
                Text(stringResource(step), textAlign = TextAlign.Start, lineHeight = 24.sp, color = Palette.dim)
            }
        }
    }
}

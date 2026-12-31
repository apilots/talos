package love.talos.account

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import love.talos.ui.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.ui.TalosColors as Palette

@Composable
fun AccountScreen(state: AccountState, onAction: (AccountAction) -> Unit) {
    var confirmingLogout by remember(state.phase, state.username) { mutableStateOf(false) }
    val requestLogout = { confirmingLogout = true }
    BoxWithConstraints(
        Modifier.fillMaxSize().background(Palette.base).safeDrawingPadding(),
        contentAlignment = Alignment.TopCenter,
    ) {
        val viewportHeight = maxHeight
        CompositionLocalProvider(
            LocalContentColor provides Palette.ink,
            LocalTextStyle provides MaterialTheme.typography.bodyMedium.copy(
                fontSize = 15.sp, lineHeight = 22.sp, letterSpacing = 0.sp, textAlign = TextAlign.Center,
            ),
        ) {
            key(state.phase) {
                Column(
                    Modifier.widthIn(max = 520.dp).fillMaxWidth()
                        .verticalScroll(rememberScrollState()).heightIn(min = viewportHeight)
                        .padding(horizontal = 26.dp).padding(top = 4.dp, bottom = 16.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    if (state.phase == AccountPhase.Directory) {
                        ComputerDirectory(state, onAction, requestLogout)
                    } else {
                        Authorization(state, onAction, requestLogout)
                    }
                }
            }
        }
    }
    if (confirmingLogout) {
        LogoutDialog(
            onDismiss = { confirmingLogout = false },
            onConfirm = {
                confirmingLogout = false
                onAction(AccountAction.Logout)
            },
        )
    }
}

@Composable
fun LogoutDialog(onDismiss: () -> Unit, onConfirm: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.account_logout_title)) },
        text = { Text(stringResource(R.string.account_logout_text)) },
        confirmButton = {
            TextButton(onClick = onConfirm) {
                Text(stringResource(R.string.account_logout), color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.account_cancel)) }
        },
    )
}

@Composable
internal fun StartupHero(icon: ImageVector, title: String, detail: String, badge: ImageVector? = null) {
    Box(Modifier.size(102.dp), contentAlignment = Alignment.Center) {
        Spacer(Modifier.requiredSize(122.dp).background(Palette.light.copy(alpha = 0.26f), CircleShape))
        Spacer(Modifier.fillMaxSize().background(Palette.panel, CircleShape).border(1.dp, Palette.line, CircleShape))
        Icon(
            icon, null, Modifier.size(73.dp).background(Palette.light, CircleShape).padding(20.dp),
            tint = if (badge == null) Palette.gold else Palette.ink,
        )
        if (badge != null) {
            Icon(
                badge, null,
                Modifier.align(Alignment.BottomEnd).offset(4.dp, 4.dp)
                    .background(Palette.base, CircleShape).padding(4.dp)
                    .background(Color(0xFF94DECF), CircleShape).padding(6.dp).size(17.dp),
                tint = Color(0xFF0D362E),
            )
        }
    }
    Text(
        title, Modifier.padding(top = 22.dp).semantics { heading(); liveRegion = LiveRegionMode.Polite },
        fontSize = 25.sp, lineHeight = 36.sp, letterSpacing = (-0.6).sp, fontWeight = FontWeight.SemiBold,
    )
    Text(detail, Modifier.padding(top = 8.dp).widthIn(max = 288.dp), color = Palette.muted, lineHeight = 25.sp)
}

@Composable
internal fun PrimaryAction(label: Int, onClick: () -> Unit) {
    Button(
        onClick = onClick,
        modifier = Modifier.fillMaxWidth().heightIn(min = 53.dp),
        colors = ButtonDefaults.buttonColors(containerColor = Palette.ink, contentColor = Palette.base),
    ) {
        Text(stringResource(label), fontSize = 16.sp, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center)
    }
}

@Composable
internal fun StartupLink(label: Int, destructive: Boolean = false, onClick: () -> Unit) {
    Box(
        Modifier.heightIn(min = 48.dp).clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            stringResource(label), fontSize = 14.sp,
            color = if (destructive) MaterialTheme.colorScheme.error else Palette.dim,
        )
    }
}

@Composable
internal fun ServiceName(name: String) {
    val label = stringResource(R.string.account_service)
    Text(
        name, Modifier.semantics { contentDescription = label; stateDescription = name },
        fontSize = 13.sp, lineHeight = 19.sp, color = Palette.muted,
    )
}

@Composable
internal fun Progress(label: Int) {
    val description = stringResource(label)
    CircularProgressIndicator(
        Modifier.size(20.dp).semantics { contentDescription = description },
        color = Palette.muted, strokeWidth = 2.dp,
    )
}

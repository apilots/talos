package love.talos.account

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.*
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowLeft
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.ui.TalosColors as Palette
import love.talos.ui.R as Artwork

@Composable
internal fun ColumnScope.Authorization(
    state: AccountState,
    onAction: (AccountAction) -> Unit,
    onLogout: () -> Unit,
) {
    val failure = (state.phase as? AccountPhase.Failure)?.reason
    val waiting = state.phase == AccountPhase.Waiting
    val backButton = waiting || failure == AccountFailure.Expired || failure == AccountFailure.Denied
    val backLink = failure != null && !backButton && state.username == null &&
        failure != AccountFailure.Storage && failure != AccountFailure.Cleanup
    val cancel = { onAction(AccountAction.Cancel) }
    BackHandler(enabled = backButton || backLink, onBack = cancel)
    if (backButton) {
        IconButton(onClick = cancel, modifier = Modifier.align(Alignment.Start).offset(x = (-7).dp)) {
            Icon(
                Icons.AutoMirrored.Outlined.KeyboardArrowLeft,
                stringResource(if (waiting) R.string.account_cancel_login else R.string.account_back_login),
                Modifier.size(44.dp).background(Palette.light, CircleShape).padding(9.dp),
                tint = Palette.dim,
            )
        }
    }
    Spacer(Modifier.height(30.dp))
    Spacer(Modifier.weight(1f))
    when (state.phase) {
        AccountPhase.SignedOut -> Welcome(state.localLogoutOnly)
        AccountPhase.Waiting -> Waiting(state)
        is AccountPhase.Failure -> {
            val message = state.phase.reason.message()
            StartupHero(message.icon, stringResource(message.title), stringResource(message.detail))
            Spacer(Modifier.height(26.dp))
            ServiceName(state.serviceName)
        }
        AccountPhase.Connecting -> {
            StartupHero(Icons.Outlined.Cloud, stringResource(R.string.account_connecting), state.serviceName, Icons.Outlined.Language)
            Spacer(Modifier.height(24.dp))
            ConnectionTrack()
        }
        AccountPhase.Directory -> return
    }
    Spacer(Modifier.weight(1f))
    Spacer(Modifier.height(44.dp))
    Column(verticalArrangement = Arrangement.spacedBy(5.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        when (state.phase) {
            AccountPhase.SignedOut -> {
                PrimaryAction(R.string.account_login) { onAction(AccountAction.SignIn(registering = false)) }
                StartupLink(R.string.account_signup) { onAction(AccountAction.SignIn(registering = true)) }
                Row(
                    Modifier.padding(top = 16.dp), horizontalArrangement = Arrangement.spacedBy(7.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(Icons.Outlined.Cloud, null, Modifier.size(16.dp), tint = Palette.muted)
                    ServiceName(state.serviceName)
                }
            }
            AccountPhase.Waiting -> PrimaryAction(R.string.account_reopen) { onAction(AccountAction.Reopen) }
            is AccountPhase.Failure -> {
                val signInAgain = backButton || failure == AccountFailure.InvalidSession
                PrimaryAction(if (signInAgain) R.string.account_again else R.string.account_retry) {
                    onAction(AccountAction.Retry)
                }
                if (state.username != null && failure != AccountFailure.Cleanup) {
                    StartupLink(R.string.account_logout, destructive = true, onClick = onLogout)
                } else if (backLink) {
                    StartupLink(R.string.account_back_login, onClick = cancel)
                }
            }
            else -> Unit
        }
    }
}

@Composable
private fun Welcome(localLogoutOnly: Boolean) {
    val shape = RoundedCornerShape(26.dp)
    Image(
        painterResource(Artwork.drawable.talos_portrait), null,
        Modifier.size(99.dp).shadow(15.dp, shape).border(1.dp, Palette.line, shape),
    )
    Text(
        "Talos", Modifier.padding(top = 15.dp).semantics { heading() },
        fontSize = 38.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-1.5).sp, lineHeight = 55.sp,
    )
    Text(stringResource(R.string.account_intro), Modifier.padding(top = 2.dp), color = Palette.muted, lineHeight = 25.sp)
    if (localLogoutOnly) {
        Text(stringResource(R.string.account_local_logout), Modifier.padding(top = 16.dp), fontSize = 13.sp)
    }
}

@Composable
private fun Waiting(state: AccountState) {
    StartupHero(
        Icons.AutoMirrored.Outlined.OpenInNew,
        stringResource(if (state.registering) R.string.account_register_browser else R.string.account_confirm_browser),
        stringResource(R.string.account_check_code),
        Icons.Outlined.Key,
    )
    if (state.userCode.isNotEmpty()) {
        SelectionContainer {
            Text(
                state.userCode, Modifier.padding(top = 26.dp),
                fontFamily = FontFamily.Monospace, fontSize = 22.sp, fontWeight = FontWeight.Medium,
            )
        }
    }
    Spacer(Modifier.height(12.dp))
    if (state.browserFailed) {
        Text(stringResource(R.string.account_browser_error), color = Palette.muted)
    } else {
        Progress(R.string.account_waiting)
    }
}

@Composable
private fun ConnectionTrack() {
    val transition = rememberInfiniteTransition(label = "Connection")
    val offset by transition.animateFloat(
        initialValue = -45f, targetValue = 45f,
        animationSpec = infiniteRepeatable(tween(1100, easing = FastOutSlowInEasing), RepeatMode.Reverse),
        label = "Track offset",
    )
    Box(Modifier.size(150.dp, 3.dp).background(Palette.light, CircleShape), contentAlignment = Alignment.Center) {
        Spacer(Modifier.offset { IntOffset(offset.dp.roundToPx(), 0) }.size(60.dp, 3.dp).background(Color(0xFF6FCEBA), CircleShape))
    }
}

private data class Message(val icon: ImageVector, val title: Int, val detail: Int)

private fun AccountFailure.message(): Message = when (this) {
    AccountFailure.Denied -> Message(Icons.Outlined.Cancel, R.string.account_denied, R.string.account_denied_text)
    AccountFailure.Expired -> Message(Icons.Outlined.Schedule, R.string.account_expired, R.string.account_expired_text)
    AccountFailure.InvalidSession -> Message(Icons.Outlined.ErrorOutline, R.string.account_invalid, R.string.account_invalid_text)
    AccountFailure.Service -> Message(Icons.Outlined.CloudOff, R.string.account_service_error, R.string.account_service_text)
    AccountFailure.Access -> Message(Icons.Outlined.ErrorOutline, R.string.account_access, R.string.account_access_text)
    AccountFailure.Storage -> Message(Icons.Outlined.ErrorOutline, R.string.account_storage, R.string.account_storage_text)
    AccountFailure.Cleanup -> Message(Icons.Outlined.ErrorOutline, R.string.account_cleanup, R.string.account_cleanup_text)
}

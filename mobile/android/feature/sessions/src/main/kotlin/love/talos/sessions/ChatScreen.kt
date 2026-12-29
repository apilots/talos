package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.sdk.Snapshot
import love.talos.ui.ProviderIcon
import love.talos.ui.TalosColors

@Composable
fun ChatScreen(
    title: String,
    computer: String,
    provider: String,
    snapshot: Snapshot?,
    draft: String,
    isNew: Boolean,
    loading: Boolean,
    sending: Boolean,
    stopping: Boolean,
    offline: Boolean,
    error: String?,
    onBack: () -> Unit,
    onDraft: (String) -> Unit,
    onSend: () -> Unit,
    onStop: () -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
    pendingText: String? = null,
    canRetry: Boolean = true,
) {
    val active = snapshot?.activeTurnId != null
    val cancelling = stopping || snapshot?.cancelling == true
    val ready = !loading && !offline && !sending && !cancelling
    val problem = error ?: if (offline) stringResource(R.string.chat_offline, computer) else null
    val displayTitle = title.takeUnless { isNew || it.isBlank() || it == "Untitled Session" }
        ?: snapshot?.messages?.firstOrNull { it.isUser }?.text?.trim()?.takeIf { it.isNotEmpty() }
        ?: stringResource(R.string.chat_new)

    Column(modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
        ChatHeader(displayTitle, computer, !offline && !loading && error == null, onBack)
        Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.Center) {
            when {
                !snapshot?.messages.isNullOrEmpty() || pendingText != null ->
                    Transcript(snapshot?.messages.orEmpty(), provider, pendingText, sending)
                isNew -> Welcome(provider)
                snapshot != null && !active && !loading ->
                    Text(stringResource(R.string.chat_empty), color = TalosColors.muted)
            }
        }
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 15.dp, vertical = 6.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            when {
                loading -> ProgressLabel(stringResource(R.string.chat_loading))
                problem != null -> Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(problem, Modifier.weight(1f).status(), color = TalosColors.dim, fontSize = 14.sp)
                    if (canRetry) {
                        TextButton(onClick = onRetry, enabled = !sending && !stopping) {
                            Text(stringResource(R.string.chat_retry))
                        }
                    }
                }
                snapshot?.waitingForInput == true && !cancelling ->
                    Text(stringResource(R.string.chat_waiting), Modifier.status(), color = TalosColors.gold)
                active || cancelling -> FilledTonalButton(
                    onClick = onStop,
                    enabled = ready,
                    colors = ButtonDefaults.filledTonalButtonColors(
                        containerColor = TalosColors.light,
                        contentColor = TalosColors.dim,
                    ),
                ) {
                    Icon(Icons.Filled.Stop, null, Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text(stringResource(if (cancelling) R.string.chat_stopping else R.string.chat_stop))
                }
                snapshot?.interrupted == true ->
                    Text(stringResource(R.string.chat_interrupted), color = TalosColors.muted, fontSize = 14.sp)
                snapshot?.lastTurnFailed == true ->
                    Text(stringResource(R.string.chat_failed), Modifier.status(), color = TalosColors.dim)
            }
            ChatComposer(
                draft = draft,
                provider = provider,
                sending = sending,
                hasPendingMessage = pendingText != null,
                running = active && !cancelling && !offline && snapshot?.waitingForInput != true,
                canSend = ready && problem == null && !active && (isNew || snapshot != null) && pendingText == null,
                onDraft = onDraft,
                onSend = onSend,
            )
        }
    }
}

internal fun Modifier.status() = semantics { liveRegion = LiveRegionMode.Polite }

@Composable
private fun ChatHeader(title: String, computer: String, online: Boolean, onBack: () -> Unit) {
    Box(
        Modifier.fillMaxWidth().padding(horizontal = 15.dp).heightIn(min = 65.dp).padding(bottom = 5.dp),
        contentAlignment = Alignment.Center,
    ) {
        IconButton(onClick = onBack, modifier = Modifier.align(Alignment.CenterStart)) {
            Box(Modifier.size(44.dp).background(TalosColors.light, CircleShape), contentAlignment = Alignment.Center) {
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowLeft, stringResource(R.string.chat_back),
                    Modifier.size(28.dp), tint = TalosColors.ink)
            }
        }
        Column(
            Modifier.padding(horizontal = 56.dp).semantics(mergeDescendants = true) { heading() },
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(title, color = TalosColors.ink, fontSize = 17.sp, fontWeight = FontWeight.SemiBold,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                if (online) Spacer(Modifier.size(6.dp).background(TalosColors.green, CircleShape))
                Text(computer, color = TalosColors.muted, fontSize = 12.sp, lineHeight = 16.sp,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
private fun Welcome(provider: String) {
    Column(
        Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(bottom = 40.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ProviderIcon(provider, 67.dp)
        Text(stringResource(R.string.chat_welcome), color = TalosColors.ink, textAlign = TextAlign.Center,
            fontSize = 20.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.45).sp)
    }
}

@Composable
internal fun ProgressLabel(label: String) {
    Row(Modifier.status(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        CircularProgressIndicator(Modifier.size(14.dp), color = TalosColors.dim, strokeWidth = 2.dp)
        Text(label, color = TalosColors.dim, fontSize = 13.sp)
    }
}

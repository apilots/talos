package love.talos.sessions

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.BrokenImage
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.*
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.ui.TalosColors
import love.talos.ui.stringResource

internal fun TeamMetadata?.style() = AvatarStyle(this?.shape ?: "orbit", this?.color ?: "ink", this?.material ?: "flat")

@Composable
internal fun TeamAvatar(
    gateway: Gateway, metadata: TeamMetadata?, size: Dp = 44.dp, status: AgentStatus? = null,
    image: String? = metadata?.imageId, style: AvatarStyle = metadata.style(), interactive: Boolean = false,
) {
    val label = status?.takeUnless { it == AgentStatus.IDLE }?.let { stringResource(it.label) }
    val modifier = Modifier.size(size).semantics {
        if (label != null) contentDescription = label
    }
    if (image == null) {
        AvatarCanvas(style, modifier, status?.name?.lowercase() ?: "idle", animate = status != null,
            live = status.takeIf { interactive })
        return
    }
    val host = LocalAvatarHost.current ?: remember { AvatarHost() }
    var photo by remember(gateway, image) { mutableStateOf<ImageBitmap?>(null) }
    var failed by remember(gateway, image) { mutableStateOf(false) }
    LaunchedEffect(gateway, image) {
        try {
            photo = host.photo(gateway, image)
        } catch (cancel: CancellationException) {
            throw cancel
        } catch (_: Exception) {
            failed = true
        }
    }
    Box(modifier, contentAlignment = Alignment.Center) {
        val bitmap = photo
        if (bitmap != null) Image(bitmap, null, Modifier.fillMaxSize().clip(CircleShape), contentScale = ContentScale.Crop)
        else if (failed) Icon(Icons.Filled.BrokenImage, stringResource(R.string.avatar_image_failed), tint = TalosColors.muted)
        else Box(Modifier.fillMaxSize().background(TalosColors.light, CircleShape))
        if (label != null) {
            val color = when (status) {
                AgentStatus.FAILED -> MaterialTheme.colorScheme.error
                AgentStatus.PAUSED, AgentStatus.OFFLINE -> TalosColors.muted
                AgentStatus.WAITING, AgentStatus.QUEUED -> TalosColors.gold
                AgentStatus.COMPLETED -> Color(0xff2bb875)
                else -> TalosColors.blue
            }
            Box(Modifier.align(Alignment.BottomEnd).size(size * .3f)
                .background(color, CircleShape).border(1.dp, TalosColors.base, CircleShape))
        }
    }
}

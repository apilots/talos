package love.talos.sessions

import android.util.LruCache
import androidx.compose.runtime.*
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import love.talos.sdk.Gateway

/** Share a draw clock and scoped photos only while Teams is mounted. */
internal class AvatarHost {
    var running by mutableStateOf(false)
    var visible by mutableIntStateOf(0)
    var tick by mutableLongStateOf(0L)
    private val photos = LruCache<Pair<Gateway, String>, ImageBitmap>(8)
    private val locks = Array(4) { Mutex() }

    suspend fun photo(gateway: Gateway, image: String): ImageBitmap {
        val key = gateway to image
        return locks[image.hashCode().and(3)].withLock {
            photos.get(key) ?: run {
                val file = gateway.attachment(image)
                check(file.id == image && file.isImage && file.projectId == null)
                val data = gateway.loadAttachment(file)
                withContext(Dispatchers.Default) { decodePhoto(data, 320).asImageBitmap() }.also { photos.put(key, it) }
            }
        }
    }
}

internal val LocalAvatarHost = staticCompositionLocalOf<AvatarHost?> { null }

@Composable
internal fun AvatarHostScope(content: @Composable () -> Unit) {
    val owner = LocalLifecycleOwner.current
    val host = remember { AvatarHost() }
    LaunchedEffect(host, owner) {
        val scale = coroutineContext[MotionDurationScale]
        owner.lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            snapshotFlow { if (host.visible == 0) 0f else scale?.scaleFactor ?: 1f }.collectLatest { factor ->
                host.running = false
                host.tick = 0
                if (factor <= 0f || !android.animation.ValueAnimator.areAnimatorsEnabled()) return@collectLatest
                val start = withFrameNanos { it }
                host.running = true
                while (isActive) {
                    delay(50)
                    host.tick = withFrameNanos { ((it - start) * 15.0 / (factor * 1e9)).toLong() }
                }
            }
        }
    }
    CompositionLocalProvider(LocalAvatarHost provides host, content = content)
}

// Observe time only during drawing, so animation does not recompose the transcript or editors.
@Composable
internal fun avatarClock(track: String, animate: Boolean, replay: Int): () -> Long {
    val host = LocalAvatarHost.current
    if (host == null || !animate || track == "paused" || track == "offline" ||
        !LocalWindowInfo.current.isWindowFocused) return { 0L }
    DisposableEffect(host) {
        host.visible++
        onDispose { host.visible-- }
    }
    return remember(host, track, replay) {
        var start = -1L
        val elapsed: () -> Long = {
            val tick = host.tick
            if (start < 0 || tick < start) start = tick
            tick - start
        }
        elapsed
    }
}

package love.talos.sessions

import android.content.res.AssetManager
import android.graphics.*
import android.util.LruCache
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.*
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import love.talos.ui.stringResource
import org.json.JSONObject
import java.io.DataInputStream

internal data class AvatarStyle(
    val shape: String = "orbit", val color: String = "ink", val material: String = "flat",
)

internal class AvatarArt(root: JSONObject, stream: DataInputStream) {
    private fun JSONObject.strings(key: String) = getJSONArray(key).let { list -> List(list.length(), list::getString) }
    val shapes = root.strings("shapes")
    val colors = root.strings("colors")
    val materials = root.strings("materials")
    val characters = root.strings("characters")
    val gestures = root.strings("gestures")
    val faces = root.strings("faces")
    val states = root.strings("states")
    val ink = root.strings("ink").map(Color::parseColor)
    val palette = root.strings("palette").map(Color::parseColor)
    val featured = root.getJSONArray("featured").let { options ->
        List(options.length()) { i ->
            val item = options.getJSONObject(i)
            AvatarStyle(item.getString("shape"), item.getString("color"), item.getString("material"))
        }
    }
    val durations = root.getJSONObject("durations")
    val tracks = buildMap {
        repeat(stream.readInt()) {
            val name = stream.readUTF()
            put(name, Array(stream.readInt()) { FloatArray(21) { stream.readFloat() } })
        }
    }
}

private object AvatarCache {
    private val lock = Mutex()
    private val decoders = Array(2) { Mutex() }
    @Volatile var art: AvatarArt? = null
        private set
    private val bitmaps = object : LruCache<String, Bitmap>(8 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap) = value.allocationByteCount
    }

    suspend fun catalog(assets: AssetManager) = lock.withLock {
        art ?: DataInputStream(assets.open("motions.bin").buffered()).use { input ->
            val options = assets.open("avatar.json").bufferedReader().use { JSONObject(it.readText()) }
            AvatarArt(options, input).also { loaded -> art = loaded }
        }
    }

    // Reuse already decoded frames on the very first draw of a new reply.
    // LruCache.get is synchronized internally. Never acquire the decoder mutex on the UI thread.
    fun cached(file: String, frames: Set<Int>, sample: Int): Map<Int, Bitmap> = buildMap {
        for (index in frames) bitmaps.get("$file:$sample:$index")?.let { put(index, it) }
    }

    // Slice only the visible avatar cells. Retaining an entire atlas per thumbnail
    // would multiply decoded memory by twelve in the shape picker.
    suspend fun cells(assets: AssetManager, file: String, frames: Set<Int>, sample: Int) =
        decoders[file.hashCode() and 1].withLock {
            val result = mutableMapOf<Int, Bitmap>()
            val missing = frames.filter { index ->
                val found = bitmaps.get("$file:$sample:$index")
                if (found != null) result[index] = found
                found == null
            }
            if (missing.isNotEmpty()) {
                val options = BitmapFactory.Options().apply { inSampleSize = sample }
                val atlas = assets.open("$file.webp").use { checkNotNull(BitmapFactory.decodeStream(it, null, options)) }
                val side = atlas.width / 4
                try {
                    for (index in missing) {
                        val bitmap = Bitmap.createBitmap(atlas, index % 4 * side, index / 4 * side, side, side)
                        result[index] = bitmap
                        bitmaps.put("$file:$sample:$index", bitmap)
                    }
                } finally {
                    atlas.recycle()
                }
            }
            result
        }
}

@Composable
internal fun rememberAvatarArt(): AvatarArt? {
    val assets = LocalContext.current.assets
    return produceState<AvatarArt?>(AvatarCache.art, assets) {
        if (value == null) value = withContext(Dispatchers.IO) { AvatarCache.catalog(assets) }
    }.value
}

internal fun frameIndex(tick: Long, count: Int): Int {
    val loop = minOf(90, count)
    return if (tick < count) tick.toInt() else count - loop + ((tick - count) % loop).toInt()
}

private val singleTap = listOf("wink", "nod", "laugh")
private val repeatTap = listOf("startle", "shake", "hop")

internal val AgentStatus.canReact get() = this != AgentStatus.COMPLETED && this != AgentStatus.PAUSED && this != AgentStatus.OFFLINE

internal fun AgentStatus.reaction(deltaMillis: Long): String? = when {
    !canReact -> null
    this == AgentStatus.IDLE -> if (deltaMillis in 0L..<650L) repeatTap.random() else singleTap.random()
    this == AgentStatus.THINKING -> "glance"
    this == AgentStatus.FAILED -> "shake"
    else -> "nod"
}

private data class Reaction(val at: Long, val start: Long, val duration: Double, val frames: Array<FloatArray>)

@Composable
internal fun AvatarCanvas(
    style: AvatarStyle, modifier: Modifier, track: String = "idle", animate: Boolean = false, replay: Int = 0,
    thumbnail: Boolean = false, live: AgentStatus? = null,
) {
    var visible by remember { mutableStateOf(false) }
    val bounds = modifier.onGloballyPositioned { visible = !it.boundsInWindow().isEmpty }
    val art = rememberAvatarArt()
    if (art == null) {
        androidx.compose.foundation.layout.Spacer(bounds)
        return
    }
    val assets = LocalContext.current.assets
    val character = style.shape in art.characters
    val material = art.materials.indexOf(style.material).coerceAtLeast(0)
    val color = art.colors.indexOf(style.color).coerceAtLeast(0)
    val shape = style.shape.takeIf { it in art.shapes } ?: "orbit"
    val file = if (character) style.shape else "$shape-${art.materials[material]}"
    val idle = art.tracks.getValue("idle")
    val frames = art.tracks[track] ?: idle
    val gesture = track.startsWith("gesture-")
    val running = visible && animate && LocalAvatarHost.current?.running == true
    var reaction by remember(style, live, running) { mutableStateOf<Reaction?>(null) }
    val overlay = reaction
    val indices = remember(character, color, frames, animate, overlay?.frames) {
        when {
            !character -> setOf(color)
            !animate -> setOf(frames.first()[5].toInt())
            else -> frames.mapTo(mutableSetOf()) { it[5].toInt() }.also { set ->
                overlay?.frames?.mapTo(set) { it[5].toInt() }
                if (gesture) idle.mapTo(set) { it[5].toInt() }
            }
        }
    }
    // Picker thumbnails need only a quarter of the decoded pixel storage.
    val sample = if (thumbnail) 2 else 1
    val cells by key(file, indices, sample) {
        val cached = remember { AvatarCache.cached(file, indices, sample) }
        produceState(cached, visible) {
            if (visible && value.size < indices.size) {
                value = withContext(Dispatchers.IO) { AvatarCache.cells(assets, file, indices, sample) }
            }
        }
    }
    val tick = avatarClock(track, visible && animate && frames.size > 1 && cells.isNotEmpty(), replay)
    val paint = remember(file, sample) { AvatarPainter() }
    val ink = art.ink[material * art.colors.size + color]
    val touch = if (running && live != null && live.canReact) {
        val description = stringResource(R.string.avatar_react)
        bounds.semantics { contentDescription = description }.clickable(
            interactionSource = remember { MutableInteractionSource() }, indication = null,
        ) {
            val now = android.os.SystemClock.uptimeMillis()
            val action = live.reaction(reaction?.let { now - it.at } ?: Long.MAX_VALUE) ?: return@clickable
            val key = if (live == AgentStatus.IDLE) "gesture-$action" else "reaction-$track"
            reaction = Reaction(now, tick(), art.durations.getDouble(action), art.tracks.getValue(key))
        }
    } else bounds
    Canvas(touch) {
        val time = tick()
        val age = time - (overlay?.start ?: 0L)
        val reacting = overlay != null && age >= 0 && age < overlay.duration * 15 && age < overlay.frames.size
        val raw = when {
            reacting -> checkNotNull(overlay).frames[age.toInt()]
            gesture && time >= frames.size -> idle[frameIndex(time - frames.size, idle.size)]
            else -> frames[frameIndex(time, frames.size)]
        }
        val lift = when {
            track != "idle" || reacting -> 1f
            size.minDimension > 48.dp.toPx() -> .8f
            character -> 1.5f
            else -> 1f
        }
        val frame = paint.motion.frame(track, time, raw, running && track != "paused" && track != "offline", lift)
        val bitmap = cells[if (character) frame[5].toInt() else color] ?: paint.lastBody ?: cells.values.firstOrNull() ?: return@Canvas
        paint.draw(drawContext.canvas.nativeCanvas, size.minDimension / 100, bitmap, frame,
            if (character) null else ink, track == "completed")
    }
}

// Blend from the actual last pose, including an interrupted tap. Cell indices are discrete.
internal class AvatarTransition {
    private var previous: String? = null
    private val current = FloatArray(21)
    private var from: FloatArray? = null

    fun frame(track: String, time: Long, raw: FloatArray, enabled: Boolean, lift: Float = 1f): FloatArray {
        if (track != previous) {
            from = if (enabled && previous != null) current.copyOf() else null
            previous = track
        }
        val start = from
        if (start == null || !enabled || time >= 5) {
            from = null
            raw.copyInto(current)
            current[1] *= lift
            return current
        }
        val t = (time / (15f * .28f)).coerceAtMost(1f)
        val blend = t * t * (3 - 2 * t)
        for (i in current.indices) {
            val end = if (i == 1) raw[i] * lift else raw[i]
            current[i] = if (i == 5) end else start[i] + (end - start[i]) * blend
        }
        return current
    }
}

private class AvatarPainter {
    // Keep the last expression on screen while the next track is decoding.
    var lastBody: Bitmap? = null
        private set
    val motion = AvatarTransition()

    private val brush = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply {
        strokeCap = Paint.Cap.ROUND
        style = Paint.Style.STROKE
    }
    private val path = Path()
    private val dest = RectF(-50f, -50f, 50f, 50f)

    fun draw(canvas: Canvas, ratio: Float, body: Bitmap, f: FloatArray, ink: Int?, smile: Boolean) {
        lastBody = body
        canvas.save()
        canvas.scale(ratio, ratio)
        canvas.save()
        canvas.translate(50 + f[0], 50 + f[1])
        canvas.rotate(Math.toDegrees(f[2].toDouble()).toFloat())
        canvas.scale(f[3], f[4])
        canvas.drawBitmap(body, null, dest, brush)
        if (ink != null) {
            brush.color = ink
            for (i in 7..14 step 7) {
                brush.strokeWidth = f[i]
                path.rewind()
                path.moveTo(f[i + 1], f[i + 2])
                path.quadTo(f[i + 3], f[i + 4], f[i + 5], f[i + 6])
                canvas.drawPath(path, brush)
            }
            if (smile) {
                brush.strokeWidth = 2.7f
                path.rewind()
                path.moveTo(-5f, 5f)
                path.quadTo(0f, 11f, 5f, 5f)
                canvas.drawPath(path, brush)
            }
        }
        canvas.restore()
        if (f[6] > 0) {
            brush.color = 0xffffb719.toInt()
            brush.strokeWidth = 2f
            val r = f[6] * 6
            canvas.drawLine(14 - r, 33f, 14 + r, 33f, brush)
            canvas.drawLine(14f, 33 - r, 14f, 33 + r, brush)
            canvas.drawLine(86 - r, 25f, 86 + r, 25f, brush)
            canvas.drawLine(86f, 25 - r, 86f, 25 + r, brush)
        }
        canvas.restore()
    }
}

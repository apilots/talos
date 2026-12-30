package love.talos.sessions

import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.os.Build
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Description
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import love.talos.ui.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.FileProvider
import kotlinx.coroutines.*
import love.talos.sdk.Attachment
import love.talos.sdk.TalosException
import love.talos.ui.TalosColors
import java.io.File
import java.nio.ByteBuffer
import kotlin.math.roundToInt

@Composable
internal fun MessageAttachments(
    attachments: List<Attachment>,
    loadAttachment: suspend (Attachment) -> ByteArray,
    resolveAttachment: suspend (String) -> Attachment,
) {
    if (attachments.isEmpty()) return
    val metadata = remember(attachments) { mutableStateMapOf<String, Attachment>() }
    var selected by remember(attachments) { mutableStateOf<Attachment?>(null) }
    val unresolved = remember(attachments) {
        mutableStateListOf<String>().apply { addAll(attachments.filter { it.mimeType.isEmpty() }.map { it.id }) }
    }
    LaunchedEffect(attachments) {
        for (file in attachments) {
            if (file.mimeType.isNotEmpty()) continue
            try {
                metadata[file.id] = resolveAttachment(file.id)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                // The unresolved placeholder lets the user retry without exposing a file ID.
            } finally {
                unresolved.remove(file.id)
            }
        }
    }
    val files = attachments.distinctBy { it.id }.map { metadata[it.id] ?: it }
    val photos = files.filter { it.isImage }
    Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (photos.isNotEmpty()) PhotoStack(photos, loadAttachment) { selected = it }
        if (unresolved.isNotEmpty()) LinearProgressIndicator(Modifier.width(120.dp))
        for (file in files.filterNot { it.isImage || it.id in unresolved }) {
            FilledTonalButton(
                onClick = { selected = file },
                colors = ButtonDefaults.filledTonalButtonColors(containerColor = TalosColors.light),
                shape = RoundedCornerShape(14.dp),
            ) {
                Icon(Icons.Default.Description, null, Modifier.size(18.dp))
                Spacer(Modifier.width(6.dp))
                Text(if (file.mimeType.isEmpty()) stringResource(R.string.attach_error) else file.label(), maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
        }
    }
    selected?.let { AttachmentDialog(it, photos, loadAttachment, resolveAttachment) { selected = null } }
}

@Composable
private fun Attachment.label() = if (mimeType.isEmpty()) stringResource(R.string.attach_unknown) else filename

@Composable
private fun PhotoStack(files: List<Attachment>, load: suspend (Attachment) -> ByteArray, select: (Attachment) -> Unit) {
    var index by remember(files) { mutableIntStateOf(0) }
    var drag by remember(files) { mutableFloatStateOf(0f) }
    val depth = minOf(2, files.lastIndex)
    val shape = RoundedCornerShape(20.dp)
    val description = stringResource(R.string.attach_preview, files[index].filename)
    fun advance(delta: Int) {
        index = (index + delta + files.size) % files.size
        drag = 0f
    }
    val swipe = if (depth == 0) Modifier else Modifier.pointerInput(files) {
        detectHorizontalDragGestures(
            onDragCancel = { drag = 0f },
            onDragEnd = {
                advance(when {
                    drag < -30.dp.toPx() -> 1
                    drag > 30.dp.toPx() -> -1
                    else -> 0
                })
            },
            onHorizontalDrag = { _, dx -> drag += dx },
        )
    }.semantics {
        scrollBy { x, _ ->
            if (x != 0f) advance(if (x > 0) 1 else -1)
            x != 0f
        }
    }
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Box(Modifier.padding(vertical = (depth * 7).dp, horizontal = 6.dp).size((188 + depth * 14).dp, 150.dp)
            .then(swipe).clickable { select(files[index]) }.semantics { contentDescription = description }) {
            for (layer in depth downTo 0) {
                val photo = files[(index + layer) % files.size]
                // Reorder existing thumbnails without starting a new download on each swipe.
                key(photo.id) {
                    Box(Modifier.offset {
                        val x = if (layer == 0) (drag * .55f).coerceIn(-68.dp.toPx(), 30.dp.toPx())
                            else (14 * layer).dp.toPx()
                        IntOffset(x.roundToInt(), 0)
                    }.rotate(5f * layer).size(188.dp, 150.dp).clip(shape)
                        .background(TalosColors.light).border(1.dp, TalosColors.line, shape),
                        contentAlignment = Alignment.Center) {
                        Preview(photo, load, thumbnail = true)
                    }
                }
            }
        }
        if (files.size > 1) {
            Text(stringResource(R.string.attach_page, index + 1, files.size), color = TalosColors.muted, fontSize = 13.sp)
        }
    }
}

@Composable
internal fun AttachmentDialog(
    initial: Attachment,
    photos: List<Attachment>,
    load: suspend (Attachment) -> ByteArray,
    resolve: suspend (String) -> Attachment,
    insert: (() -> Unit)? = null,
    dismiss: () -> Unit,
) {
    var ready by remember(initial) { mutableStateOf(false) }
    var file by remember(initial) { mutableStateOf(initial) }
    var failed by remember(initial) { mutableStateOf(false) }
    LaunchedEffect(initial) {
        if (initial.mimeType.isEmpty()) {
            try {
                file = resolve(initial.id)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                failed = true
            }
        }
    }
    val files = if (file.isImage && file in photos) photos else listOf(file)
    val pager = rememberPagerState(initialPage = files.indexOf(file)) { files.size }
    Dialog(onDismissRequest = dismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Column(Modifier.fillMaxSize().background(TalosColors.base).safeDrawingPadding()) {
            Row(Modifier.padding(start = 16.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(files[pager.currentPage.coerceAtMost(files.lastIndex)].label(), Modifier.weight(1f),
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (files.size > 1) Text(stringResource(R.string.attach_page, pager.currentPage + 1, files.size))
                IconButton(onClick = dismiss) { Icon(Icons.Default.Close, stringResource(R.string.attach_close)) }
            }
            HorizontalPager(pager, Modifier.weight(1f).fillMaxWidth()) { index ->
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    when {
                        failed -> Text(stringResource(R.string.attach_error))
                        file.mimeType.isEmpty() -> CircularProgressIndicator()
                        else -> Preview(files[index], load, thumbnail = false) { ready = true }
                    }
                }
            }
            if (insert != null && ready) {
                HorizontalDivider()
                TextButton(insert, Modifier.fillMaxWidth().heightIn(min = 57.dp)) {
                    Text(stringResource(R.string.workspace_insert))
                }
            }
        }
    }
}

internal val Attachment.isMarkdown get() =
    mimeType.substringBefore(';').lowercase() in setOf("text/markdown", "text/x-markdown") ||
        filename.substringAfterLast('.', "").lowercase() in setOf("md", "markdown")

@Composable
private fun Preview(file: Attachment, load: suspend (Attachment) -> ByteArray, thumbnail: Boolean, onReady: () -> Unit = {}) {
    var bitmap by remember(file) { mutableStateOf<ImageBitmap?>(null) }
    var text by remember(file) { mutableStateOf<String?>(null) }
    var document by remember(file) { mutableStateOf<ByteArray?>(null) }
    var error by remember(file) { mutableIntStateOf(0) }
    LaunchedEffect(file) {
        try {
            val data = load(file)
            val mime = file.mimeType.substringBefore(';').lowercase()
            when {
                file.isImage -> bitmap = withContext(Dispatchers.Default) {
                    decodePhoto(data, if (thumbnail) 640 else 2048).asImageBitmap()
                }
                file.isMarkdown || mime.startsWith("text/") || mime in listOf("application/json", "application/xml") ->
                    text = data.decodeToString(throwOnInvalidSequence = true)
                else -> document = data
            }
            onReady()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            error = if ((failure as? TalosException)?.code == "previewTooLarge") R.string.attach_large else R.string.attach_error
        }
    }
    when {
        error != 0 -> Text(stringResource(error), color = TalosColors.muted)
        bitmap != null -> Image(checkNotNull(bitmap), null, Modifier.fillMaxSize(),
            contentScale = if (thumbnail) ContentScale.Crop else ContentScale.Fit)
        text != null -> SelectionContainer {
            Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp)) {
                if (file.isMarkdown) {
                    AssistantMarkdown(text.orEmpty())
                } else {
                    Text(text.orEmpty())
                }
            }
        }
        document != null -> OpenDocument(file, checkNotNull(document))
        else -> CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
    }
}

internal fun decodePhoto(bytes: ByteArray, limit: Int): Bitmap {
    if (Build.VERSION.SDK_INT >= 28) {
        return ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(bytes))) { decoder, info, _ ->
            val edge = maxOf(info.size.width, info.size.height)
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            decoder.setTargetSampleSize((edge + limit - 1) / limit)
        }
    }
    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    options.inJustDecodeBounds = false
    options.inSampleSize = 1
    while (maxOf(options.outWidth, options.outHeight) / options.inSampleSize > limit) options.inSampleSize *= 2
    return checkNotNull(BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options))
}

@Composable
private fun OpenDocument(file: Attachment, bytes: ByteArray) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var unavailable by remember { mutableStateOf(false) }
    var document by remember { mutableStateOf<File?>(null) }
    DisposableEffect(file) { onDispose { document?.delete() } }
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Text(file.mimeType, color = TalosColors.muted)
        Button(onClick = {
            scope.launch {
                try {
                    val target = document ?: File.createTempFile("preview-", null,
                        File(context.cacheDir, "documents").apply { mkdirs() }).also { document = it }
                    withContext(Dispatchers.IO) { target.writeBytes(bytes) }
                    val uri = FileProvider.getUriForFile(context, "${context.packageName}.attachments", target, file.filename)
                    context.startActivity(Intent(Intent.ACTION_VIEW).apply {
                        setDataAndType(uri, file.mimeType)
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    })
                } catch (error: CancellationException) {
                    throw error
                } catch (_: Exception) {
                    unavailable = true
                }
            }
        }) { Text(stringResource(R.string.attach_open)) }
        if (unavailable) Text(stringResource(R.string.attach_no_viewer))
    }
}

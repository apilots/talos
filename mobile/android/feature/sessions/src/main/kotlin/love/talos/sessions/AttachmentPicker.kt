package love.talos.sessions

import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.*
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import love.talos.ui.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import love.talos.sdk.Attachment
import love.talos.sdk.Mode
import love.talos.sdk.ModeSnapshot
import love.talos.sdk.AttachmentPage
import love.talos.ui.TalosColors
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException

private const val MAX_FILE_BYTES = 20 * 1024 * 1024
internal class TooLarge : IOException()

internal class UploadQueue {
    val pending = mutableStateListOf<Uri>()
    var error by mutableStateOf<String?>(null)
    val busy get() = pending.isNotEmpty()
    fun remove() {
        if (pending.isNotEmpty()) pending.removeAt(0)
        error = null
    }
}

internal fun Context.readFile(uri: Uri, limit: Int = MAX_FILE_BYTES): Pair<String, ByteArray> {
    // Picker URIs are opaque. Do not accept file:// paths supplied by a third-party provider.
    if (uri.scheme != "content") throw IOException()
    val name = contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
        if (it.moveToFirst()) it.getString(0) else null
    } ?: throw IOException()
    val bytes = ByteArrayOutputStream()
    contentResolver.openInputStream(uri)?.use { input ->
        val buffer = ByteArray(32 * 1024)
        while (true) {
            val count = input.read(buffer)
            if (count < 0) break
            if (count == 0 || count > limit - bytes.size()) throw TooLarge()
            bytes.write(buffer, 0, count)
        }
    } ?: throw IOException()
    val data = bytes.toByteArray()
    // Preserve original bytes in the gateway image allowlist. Normalize phone formats
    // such as HEIC to an oriented, bounded JPEG before presenting them for upload.
    val mime = contentResolver.getType(uri)
    if (mime?.startsWith("image/") == true && mime !in listOf("image/jpeg", "image/png", "image/webp")) {
        val bitmap = decodePhoto(data, 2560)
        try {
            bytes.reset()
            if (!bitmap.compress(Bitmap.CompressFormat.JPEG, 90, bytes)) throw IOException()
            if (bytes.size() > limit) throw TooLarge()
            return name.substringBeforeLast('.') + ".jpg" to bytes.toByteArray()
        } finally {
            bitmap.recycle()
        }
    }
    return name to data
}

@Composable
internal fun AttachmentPicker(
    queue: UploadQueue,
    editable: Boolean,
    upload: suspend (String, ByteArray) -> Attachment,
    onAttach: (Attachment) -> Unit,
    computerFiles: (suspend (String?) -> AttachmentPage)?,
    onUploadBusy: (Boolean) -> Unit,
    modes: ModeSnapshot?,
    onMode: (Mode?) -> Unit,
    onPlugins: (() -> Unit)? = null,
    allowModes: Boolean = true,
) {
    val context = LocalContext.current
    var browse by remember { mutableStateOf(false) }
    if (browse && computerFiles != null && editable) {
        ComputerFilesSheet(computerFiles, onAttach) { browse = false }
    }
    var expanded by remember { mutableStateOf(false) }
    var camera by rememberSaveable { mutableStateOf<Uri?>(null) }
    var unavailable by remember { mutableStateOf(false) }
    val accept: (List<Uri>) -> Unit = { uris ->
        if (editable && !queue.busy) {
            val allowed = uris.filter { it.scheme == "content" && it.authority != "${context.packageName}.attachments" }
            queue.pending.addAll(allowed.distinct())
            unavailable = allowed.size != uris.size
        }
    }
    val photos = rememberLauncherForActivityResult(PickMultipleVisualMedia(), accept)
    val files = rememberLauncherForActivityResult(OpenMultipleDocuments(), accept)
    val capture = rememberLauncherForActivityResult(TakePicture()) { ok ->
        camera?.let { uri ->
            if (ok && editable) queue.pending.add(uri) else context.contentResolver.delete(uri, null, null)
        }
        camera = null
    }
    val busy by rememberUpdatedState(onUploadBusy)
    LaunchedEffect(queue.busy) { busy(queue.busy) }
    DisposableEffect(queue) { onDispose { busy(false) } }
    // Read one file at a time, in selection order, and retain only references in the draft.
    val uri = queue.pending.firstOrNull()
    val attach by rememberUpdatedState(onAttach)
    LaunchedEffect(uri, queue.error, editable) {
        if (uri == null || queue.error != null || !editable) return@LaunchedEffect
        var name = context.getString(R.string.attach_files)
        try {
            val (filename, data) = withContext(Dispatchers.IO) { context.readFile(uri) }
            name = filename
            ensureActive()
            val file = upload(filename, data)
            ensureActive()
            if (queue.pending.firstOrNull() == uri) {
                attach(file)
                queue.remove()
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            ensureActive()
            if (queue.pending.firstOrNull() != uri) return@LaunchedEffect
            queue.error = when {
                error is TooLarge -> context.getString(R.string.attach_limit)
                (error as? love.talos.sdk.TalosException)?.code == "unsupportedMediaType" ->
                    context.getString(R.string.attach_unsupported, name)
                else -> context.getString(R.string.attach_failed, name)
            }
        }
    }
    DisposableEffect(uri) {
        onDispose {
            if (uri?.authority == "${context.packageName}.attachments") {
                context.contentResolver.delete(uri, null, null)
            }
        }
    }
    Box {
        IconButton(onClick = { expanded = true }, enabled = editable && !queue.busy) {
            Icon(Icons.Default.Add, stringResource(R.string.attach_add))
        }
        DropdownMenu(expanded, onDismissRequest = { expanded = false }) {
            @Composable
            fun Choice(label: Int, icon: ImageVector, launch: () -> Unit) {
                DropdownMenuItem(text = { Text(stringResource(label)) }, leadingIcon = { Icon(icon, null) }, onClick = {
                    expanded = false
                    try {
                        launch()
                    } catch (_: Exception) {
                        camera?.let { context.contentResolver.delete(it, null, null) }
                        camera = null
                        unavailable = true
                    }
                })
            }
            Choice(R.string.attach_photos, Icons.Default.PhotoLibrary) {
                photos.launch(PickVisualMediaRequest(PickVisualMedia.ImageOnly))
            }
            Choice(R.string.attach_camera, Icons.Default.PhotoCamera) {
                val dir = File(context.cacheDir, "captures").apply { mkdirs() }
                val file = File.createTempFile("photo-", ".jpg", dir)
                val target = FileProvider.getUriForFile(context, "${context.packageName}.attachments", file)
                camera = target
                capture.launch(target)
            }
            Choice(R.string.attach_files, Icons.Default.Folder) { files.launch(arrayOf("*/*")) }
            if (computerFiles != null) Choice(R.string.attach_computer, Icons.Default.Computer) { browse = true }
            if (onPlugins != null) Choice(R.string.commands_plugins, Icons.Default.Extension, onPlugins)
            if (allowModes && modes?.canStart(Mode.GOAL) != false) Choice(R.string.goal_label, Icons.Default.TrackChanges) { onMode(Mode.GOAL) }
            if (allowModes && modes?.canStart(Mode.LOOP) != false) Choice(R.string.loop_label, Icons.Default.Repeat) { onMode(Mode.LOOP) }
        }
    }
    if (unavailable) {
        AlertDialog(onDismissRequest = { unavailable = false }, text = { Text(stringResource(R.string.attach_picker_failed)) },
            confirmButton = { TextButton(onClick = { unavailable = false }) { Text(stringResource(R.string.attach_close)) } })
    }
}

@Composable
internal fun StagedAttachments(
    files: List<Attachment>,
    editable: Boolean,
    queue: UploadQueue,
    load: suspend (Attachment) -> ByteArray,
    resolve: suspend (String) -> Attachment,
    remove: (Attachment) -> Unit,
) {
    var selected by remember { mutableStateOf<Attachment?>(null) }
    if (files.isNotEmpty()) {
        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            for (file in files) {
                InputChip(
                    selected = false, onClick = { selected = file },
                    label = { Text(file.filename, Modifier.widthIn(max = 140.dp), maxLines = 1, overflow = TextOverflow.Ellipsis) },
                    leadingIcon = { Icon(if (file.isImage) Icons.Default.Image else Icons.Default.Description, null) },
                    trailingIcon = {
                        IconButton(onClick = { remove(file) }, enabled = editable) {
                            Icon(Icons.Default.Close, stringResource(R.string.attach_remove, file.filename))
                        }
                    },
                )
            }
        }
    }
    selected?.let { file ->
        AttachmentDialog(file, files.filter { it.isImage }, load, resolve) { selected = null }
    }
    if (queue.busy) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            val label = queue.error ?: stringResource(R.string.attach_uploading)
            Box(Modifier.weight(1f)) {
                if (queue.error == null) ProgressLabel(label)
                else Text(label, Modifier.status(), color = TalosColors.dim, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
            if (queue.error != null) TextButton(onClick = { queue.error = null }) { Text(stringResource(R.string.chat_retry)) }
            IconButton(onClick = { queue.remove() }) {
                Icon(Icons.Default.Close, stringResource(R.string.attach_remove, label))
            }
        }
    }
}

package love.talos.sessions

import android.graphics.BitmapFactory
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.OpenDocument
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.ui.TalosColors
import love.talos.ui.stringResource

private val formats = arrayOf("image/png", "image/jpeg", "image/webp")
private const val IMAGE_LIMIT = 2 * 1024 * 1024

internal fun TeamDraft.withAvatar(style: AvatarStyle, character: Boolean = false) = copy(
    shape = style.shape, color = if (character) "ink" else style.color,
    material = style.material.takeUnless { character }, imageId = null,
)

internal fun TeamDraft.withImage(id: String) = copy(imageId = id, shape = null, color = null, material = null)

@Composable
internal fun TeamAvatarEditor(gateway: Gateway, original: TeamMetadata?, draft: TeamDraft, update: (TeamDraft) -> Unit) {
    var picker by remember { mutableStateOf(false) }
    val image = draft.imageId ?: original?.imageId?.takeIf { draft.shape == null }
    val style = draft.shape?.let { AvatarStyle(it, draft.color ?: "ink", draft.material ?: "flat") } ?: original.style()
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(stringResource(R.string.team_avatar), Modifier.weight(1f))
        TeamAvatar(gateway, original, 48.dp, AgentStatus.IDLE, image, style)
        TextButton(onClick = { picker = true }) { Text(stringResource(R.string.avatar_choose)) }
    }
    if (picker) WorkersSheet(stringResource(R.string.avatar_choose), { picker = false },
        modifier = Modifier.statusBarsPadding()) {
        val art = rememberAvatarArt()
        if (art != null) AvatarOptions(gateway, art, style, image) { selection, photo, character ->
            update(if (photo == null) draft.withAvatar(selection, character) else draft.withImage(photo))
            picker = false
        }
    }
}

@Composable
private fun ColumnScope.AvatarOptions(
    gateway: Gateway, art: AvatarArt, initial: AvatarStyle, photo: String?,
    done: (AvatarStyle, String?, Boolean) -> Unit,
) {
    var tab by remember { mutableIntStateOf(if (photo != null) 2 else if (initial.shape in art.characters) 1 else 0) }
    var shape by remember { mutableStateOf(initial.takeIf { it.shape in art.shapes } ?: AvatarStyle()) }
    var character by remember { mutableStateOf(initial.takeIf { it.shape in art.characters } ?: AvatarStyle(art.characters.first())) }
    var image by remember { mutableStateOf(photo) }
    var upload by remember { mutableStateOf(false) }
    var preview by remember { mutableStateOf(true) }
    var mode by remember { mutableIntStateOf(0) }
    var track by remember { mutableStateOf("idle") }
    var replay by remember { mutableIntStateOf(0) }
    var gesture by remember { mutableIntStateOf(0) }
    val style = if (tab == 1) character else shape
    val labels = listOf(R.string.avatar_shape, R.string.avatar_character, R.string.avatar_upload)
    Tabs(labels, tab, !upload) {
        tab = it
        track = "idle"
        mode = 0
    }
    val window = LocalWindowInfo.current.containerSize
    val portraitSize = if (window.height < 500 * LocalDensity.current.density) 58.dp else 112.dp
    val previewLabel = stringResource(R.string.avatar_preview_expression)
    if (tab != 2) {
        val interactive = Modifier.align(Alignment.CenterHorizontally).size(portraitSize)
            .testTag("teams.avatar.play")
            .clickable(enabled = android.animation.ValueAnimator.areAnimatorsEnabled()) {
                mode = 2
                track = "gesture-" + art.gestures[gesture++ % art.gestures.size]
                replay++
            }.semantics { contentDescription = previewLabel }
        AvatarCanvas(style, interactive, track, true, replay)
    }
    Column(Modifier.weight(1f, fill = false).fillMaxWidth().verticalScroll(key(tab) { rememberScrollState() })
        .padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally) {
        if (tab == 2) {
            image?.let { TeamAvatar(gateway, null, 96.dp, image = it) }
            ImagePicker(gateway, upload, { upload = it }) { image = it }
        } else {
            val toggle = stringResource(if (preview) R.string.avatar_hide_preview else R.string.avatar_preview_expression)
            Row(Modifier.fillMaxWidth().testTag("teams.avatar.preview")
                .clickable(onClickLabel = toggle) {
                    preview = !preview
                    track = "idle"
                    mode = 0
                }.heightIn(min = 44.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(previewLabel, Modifier.weight(1f))
                Icon(if (preview) Icons.Filled.KeyboardArrowDown else Icons.AutoMirrored.Filled.KeyboardArrowRight, null)
            }
            if (preview) {
                Tabs(listOf(R.string.avatar_states, R.string.avatar_faces, R.string.avatar_gestures), mode, true) {
                    mode = it
                    track = if (it == 1) "face-natural" else "idle"
                }
                val prefix = listOf("", "face-", "gesture-")[mode]
                val options = listOf(art.states, art.faces, art.gestures)[mode]
                Grid(listOf("state", "face", "gesture")[mode], options, 4, { prefix + it == track }, { track = prefix + it; replay++ }) { _, text -> Label(text) }
                Text(stringResource(R.string.avatar_preview_hint), fontSize = 12.sp, color = TalosColors.muted)
            }
            HorizontalDivider(color = TalosColors.line)
            if (tab == 0) ShapeOptions(art, shape) { shape = it }
            else Grid("character", art.characters, 5, { character.shape == it }, { character = AvatarStyle(it) }) { name, text ->
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    AvatarCanvas(AvatarStyle(name), Modifier.size(56.dp), thumbnail = true)
                    Label(text)
                }
            }
        }
    }
    Button(onClick = { done(style, image.takeIf { tab == 2 }, tab == 1) },
        enabled = !upload && (tab != 2 || image != null),
        modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 6.dp).testTag("teams.avatar.done")) {
        Text(stringResource(R.string.avatar_done))
    }
}

@Composable
private fun ShapeOptions(art: AvatarArt, style: AvatarStyle, select: (AvatarStyle) -> Unit) {
    val featured = art.featured
    Grid("featured", featured.map { it.shape }, 5, { name -> style in featured && style.shape == name },
        { name -> select(featured.first { it.shape == name }) }) { name, _ ->
        AvatarCanvas(featured.first { it.shape == name }, Modifier.size(40.dp), thumbnail = true)
    }
    Grid("material", art.materials, 5, { it == style.material }, { select(style.copy(material = it)) }) { _, label -> Label(label) }
    Grid("shape", art.shapes, 5, { it == style.shape }, { select(style.copy(shape = it)) }) { id, _ ->
        AvatarCanvas(style.copy(shape = id), Modifier.size(40.dp), thumbnail = true)
    }
    Grid("color", art.colors, 6, { it == style.color }, { select(style.copy(color = it)) }) { id, _ ->
        Box(Modifier.size(26.dp).background(Color(art.palette[art.colors.indexOf(id)]), CircleShape))
    }
}

@Composable
private fun Label(label: String) = Text(label, fontSize = 12.sp, lineHeight = 15.sp, textAlign = TextAlign.Center)

@Composable
private fun Tabs(labels: List<Int>, selected: Int, enabled: Boolean, choose: (Int) -> Unit) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp)) {
        labels.forEachIndexed { index, id ->
            val current = selected == index
            Box(Modifier.weight(1f).clip(RoundedCornerShape(12.dp))
                .background(if (current) TalosColors.light else Color.Transparent)
                .selectable(current, enabled = enabled, role = Role.Tab) { choose(index) }.heightIn(min = 44.dp),
                contentAlignment = Alignment.Center) {
                Text(stringResource(id), color = if (current) TalosColors.blue else TalosColors.muted, fontSize = 14.sp)
            }
        }
    }
}

@Composable
private fun Grid(
    kind: String, options: List<String>, maxColumns: Int, selected: (String) -> Boolean, choose: (String) -> Unit,
    content: @Composable (String, String) -> Unit,
) {
    val shape = RoundedCornerShape(10.dp)
    val density = LocalDensity.current
    val available = LocalWindowInfo.current.containerSize.width / density.density - 32
    val width = if (density.fontScale >= 1.4f) 100 else if (kind == "character") 70 else 52
    val columns = (available / width).toInt().coerceIn(1, maxColumns)
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        for (row in options.chunked(columns)) Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            for (option in row) {
                val label = stringResource(avatarNames.getValue(option))
                val current = selected(option)
                Box(Modifier.weight(1f).clip(shape)
                    .background(if (current) TalosColors.light else Color.Transparent)
                    .then(if (current) Modifier.border(1.dp, TalosColors.blue, shape) else Modifier)
                    .testTag("teams.avatar.$kind.$option").selectable(current, role = Role.RadioButton) { choose(option) }
                    .semantics { contentDescription = label }.heightIn(min = 46.dp).padding(2.dp),
                    contentAlignment = Alignment.Center) { content(option, label) }
            }
            repeat(columns - row.size) { Spacer(Modifier.weight(1f)) }
        }
    }
}

private fun Attachment.avatarImage() = projectId == null && mimeType in formats && sizeBytes in 1..IMAGE_LIMIT.toLong()

@Composable
private fun ImagePicker(gateway: Gateway, busy: Boolean, uploading: (Boolean) -> Unit, choose: (String) -> Unit) {
    var library by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<Int?>(null) }
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val picker = rememberLauncherForActivityResult(OpenDocument()) { uri ->
        if (uri != null && !busy) scope.launch {
            uploading(true)
            error = null
            try {
                val content = withContext(Dispatchers.IO) {
                    check(uri.scheme == "content" && uri.authority != "${context.packageName}.attachments")
                    if (context.contentResolver.getType(uri) !in formats) return@withContext null
                    val file = context.readFile(uri, IMAGE_LIMIT)
                    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                    BitmapFactory.decodeByteArray(file.second, 0, file.second.size, options)
                    file.takeIf { options.outMimeType in formats && options.outWidth > 0 && options.outHeight > 0 }
                }
                if (content == null) error = R.string.avatar_image_type
                else {
                    val file = gateway.uploadAttachment(content.first, content.second)
                    ensureActive()
                    check(file.avatarImage())
                    choose(file.id)
                }
            } catch (cancel: CancellationException) {
                throw cancel
            } catch (_: TooLarge) {
                error = R.string.avatar_image_size
            } catch (_: Exception) {
                error = R.string.avatar_image_failed
            } finally {
                uploading(false)
            }
        }
    }
    OutlinedButton(enabled = !busy, onClick = { picker.launch(formats) }) { Text(stringResource(R.string.avatar_upload_image)) }
    Text(stringResource(R.string.avatar_image_hint), color = TalosColors.muted)
    TextButton(enabled = !busy, onClick = { library = true }) { Text(stringResource(R.string.team_pick_image)) }
    if (busy) LinearProgressIndicator()
    error?.let { Text(stringResource(it), color = MaterialTheme.colorScheme.error) }
    if (library) ComputerFilesSheet(files = { cursor ->
        val page = gateway.computerFiles(null, cursor)
        page.copy(files = page.files.filter { it.avatarImage() })
    }, onAttach = { choose(it.id); error = null }, onDismiss = { library = false })
}

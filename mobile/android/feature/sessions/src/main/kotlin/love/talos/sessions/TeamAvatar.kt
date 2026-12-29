package love.talos.sessions

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.*
import androidx.compose.ui.graphics.*
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.*
import love.talos.sdk.*
import love.talos.ui.TalosColors
import kotlin.math.cos
import kotlin.math.sin

private val presets = listOf("orbit" to "blue", "clover" to "orange", "arch" to "mint",
    "petal" to "lilac", "capsule" to "red", "hex" to "ink")

@Composable
internal fun TeamAvatar(
    gateway: Gateway, metadata: TeamMetadata?, size: Dp = 44.dp, image: String? = metadata?.imageId,
) {
    var photo by remember(gateway, image) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(gateway, image) {
        if (image.isNullOrBlank()) return@LaunchedEffect
        try {
            val file = gateway.attachment(image)
            if (file.id != image || !file.isImage || file.projectId != null) return@LaunchedEffect
            val data = gateway.loadAttachment(file)
            photo = withContext(Dispatchers.Default) { decodePhoto(data, 160).asImageBitmap() }
        } catch (cancel: CancellationException) {
            throw cancel
        } catch (_: Exception) {
            // Keep the local preset if the original image is unavailable.
        }
    }
    val bitmap = photo
    if (bitmap != null) Image(bitmap, null, Modifier.size(size).clip(CircleShape), contentScale = ContentScale.Crop)
    else Face(metadata?.shape, metadata?.color, Modifier.size(size))
}

@Composable
private fun Face(shape: String?, color: String?, modifier: Modifier) {
    val fill = when (color) {
        "mint", "olive" -> Color(0xff76d6af)
        "sand", "orange", "coral" -> Color(0xffffae61)
        "pink", "red" -> Color(0xffff8077)
        "lilac" -> Color(0xffb39af5)
        "ink" -> Color(0xff333647)
        else -> Color(0xff77b4ff)
    }
    Canvas(modifier) {
        val d = size.minDimension
        when (shape) {
            "clover", "petal" -> repeat(4) { i ->
                val angle = Math.PI * i / 2 + if (shape == "clover") Math.PI / 4 else 0.0
                drawCircle(fill, d * .29f, center + Offset(cos(angle).toFloat(), sin(angle).toFloat()) * (d * .21f))
            }
            "hex" -> drawPath(Path().apply {
                moveTo(d * .25f, 0f); lineTo(d * .75f, 0f); lineTo(d, d * .5f)
                lineTo(d * .75f, d); lineTo(d * .25f, d); lineTo(0f, d * .5f); close()
            }, fill)
            "arch" -> {
                drawCircle(fill)
                drawRoundRect(fill, Offset(0f, d * .4f), Size(d, d * .6f), CornerRadius(d * .14f))
            }
            "capsule" -> drawRoundRect(fill, Offset(0f, d * .1f), Size(d, d * .8f), CornerRadius(d * .4f))
            else -> drawCircle(fill)
        }
        for (x in listOf(.35f, .57f)) drawRoundRect(if (color == "ink") Color.White else Color(0xff16243a),
            Offset(x * d, .39f * d), Size(.08f * d, .22f * d), CornerRadius(.05f * d))
    }
}

@Composable
internal fun TeamAvatarEditor(gateway: Gateway, original: TeamMetadata?, draft: TeamDraft, update: (TeamDraft) -> Unit) {
    var picker by remember { mutableStateOf(false) }
    val image = draft.imageId ?: original?.imageId?.takeIf { draft.shape == null }
    val title = stringResource(R.string.team_avatar)
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(title, Modifier.weight(1f))
        if (image != null) TeamAvatar(gateway, original, image = image)
        TextButton(onClick = { picker = true }) { Text(stringResource(R.string.team_pick_image)) }
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
        presets.forEachIndexed { index, (shape, color) ->
            val selected = image == null && (draft.shape ?: original?.shape ?: "orbit") == shape
            Face(shape, color, Modifier.size(46.dp).clip(CircleShape)
                .selectable(selected, role = Role.RadioButton) { update(draft.copy(shape = shape, color = color, imageId = null)) }
                .semantics { contentDescription = "$title ${index + 1}" }
                .then(if (selected) Modifier.border(2.dp, TalosColors.blue, CircleShape) else Modifier).padding(5.dp))
        }
    }
    if (picker) ComputerFilesSheet(files = { cursor ->
        val page = gateway.computerFiles(null, cursor)
        page.copy(files = page.files.filter { it.isImage && it.projectId == null })
    }, onAttach = { update(draft.copy(imageId = it.id, shape = null, color = null)) }, onDismiss = { picker = false })
}

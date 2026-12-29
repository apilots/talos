package love.talos.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Terminal
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.Dp

// Dialogs and bottom sheets install their own system configuration. Carry the
// appearance resolved at the app root across those windows, like LocalTalosResources.
private val LocalTalosDark = compositionLocalOf<Boolean?> { null }

@Composable
private fun darkAppearance() = LocalTalosDark.current ?: isSystemInDarkTheme()

object TalosColors {
    @Composable private fun adaptive(dark: Long, light: Long) =
        Color(if (darkAppearance()) dark else light)
    val base: Color @Composable get() = adaptive(0xff090a0c, 0xffffffff)
    val ink: Color @Composable get() = adaptive(0xfff1f1f3, 0xff15171b)
    val muted: Color @Composable get() = adaptive(0xff999ba4, 0xff696d76)
    val dim: Color @Composable get() = adaptive(0xffc6c7cd, 0xff404552)
    val panel: Color @Composable get() = adaptive(0xff16171b, 0xfff8f9fb)
    val line: Color @Composable get() = adaptive(0xff292a30, 0xffe6e8ed)
    val light: Color @Composable get() = adaptive(0xff202125, 0xffeef0f4)
    val raised: Color @Composable get() = adaptive(0xff33343a, 0xffffffff)
    val blue: Color @Composable get() = adaptive(0xff86b6ff, 0xff175dc9)
    val gold: Color @Composable get() = adaptive(0xfff4b96d, 0xff985900)
    val green: Color @Composable get() = adaptive(0xff51c78e, 0xff178658)
    val mint: Color @Composable get() = adaptive(0xff90dfcd, 0xff117b70)
    val chartMuted: Color @Composable get() = adaptive(0xff38615d, 0xffa4d1c9)
    val bubble: Color @Composable get() = adaptive(0xff203c5f, 0xffdbeaff)
    val bubbleText: Color @Composable get() = adaptive(0xffeff6ff, 0xff122a4a)
}

@Composable
fun TalosTheme(content: @Composable () -> Unit) {
    val dark = darkAppearance()
    CompositionLocalProvider(LocalTalosDark provides dark) {
        val colors = if (dark) darkColorScheme() else lightColorScheme()
        MaterialTheme(colorScheme = colors.copy(
            primary = TalosColors.ink, onPrimary = TalosColors.base,
            surface = TalosColors.base, onSurface = TalosColors.ink,
            background = TalosColors.base, onBackground = TalosColors.ink,
            surfaceVariant = TalosColors.panel, onSurfaceVariant = TalosColors.dim,
            outlineVariant = TalosColors.line
        )) { Surface(content = content) }
    }
}

@Composable
fun ProviderIcon(id: String, size: Dp, modifier: Modifier = Modifier) {
    val asset = when (id) {
        "kernel" -> R.drawable.talos_portrait
        "codex" -> R.drawable.provider_codex
        "pi" -> R.drawable.provider_pi
        "claude" -> R.drawable.provider_anthropic
        "antigravity" -> R.drawable.provider_antigravity
        else -> null
    }
    val bounds = modifier.size(size)
    if (asset == null) Icon(Icons.Default.Terminal, null, bounds)
    else Image(painterResource(asset), null, if (id == "kernel") bounds.clip(CircleShape) else bounds)
}

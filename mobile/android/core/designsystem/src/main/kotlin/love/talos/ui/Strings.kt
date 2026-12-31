package love.talos.ui

import android.content.res.Resources
import androidx.annotation.PluralsRes
import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext

/** Keep the app locale across separate Android windows such as dialogs and sheets. */
val LocalTalosResources = compositionLocalOf<Resources?> { null }

@Composable
@ReadOnlyComposable
private fun resources(): Resources {
    LocalConfiguration.current
    return LocalTalosResources.current ?: LocalContext.current.resources
}

@Composable
@ReadOnlyComposable
fun stringResource(@StringRes id: Int, vararg args: Any): String =
    if (args.isEmpty()) resources().getString(id) else resources().getString(id, *args)

@Composable
@ReadOnlyComposable
fun pluralStringResource(@PluralsRes id: Int, count: Int, vararg args: Any): String =
    if (args.isEmpty()) resources().getQuantityString(id, count)
    else resources().getQuantityString(id, count, *args)

package love.talos.sessions

import android.content.Context
import android.content.res.Configuration
import android.view.ContextThemeWrapper
import androidx.compose.runtime.*
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import love.talos.ui.LocalTalosResources
import love.talos.ui.TalosTheme
import java.util.Locale

internal enum class Appearance(val title: Int, val night: Int?) {
    Light(R.string.pref_light, Configuration.UI_MODE_NIGHT_NO),
    Dark(R.string.pref_dark, Configuration.UI_MODE_NIGHT_YES),
    System(R.string.pref_system, null),
}

internal enum class Language(val title: Int, val tag: String?) {
    System(R.string.pref_system, null),
    Chinese(R.string.pref_chinese, "zh-CN"),
    English(R.string.pref_english, "en"),
}

internal class DevicePreferences(context: Context) {
    private val values = context.getSharedPreferences("appearance", Context.MODE_PRIVATE)
    var appearance by mutableStateOf(Appearance.entries.find { it.name == values.getString("theme", null) } ?: Appearance.System)
        private set
    var language by mutableStateOf(Language.entries.find { it.name == values.getString("language", null) } ?: Language.System)
        private set

    fun choose(option: Appearance) {
        values.edit().putString("theme", option.name).apply()
        appearance = option
    }

    fun choose(option: Language) {
        values.edit().putString("language", option.name).apply()
        language = option
    }
}

internal val LocalPreferences = staticCompositionLocalOf<DevicePreferences> { error("Missing PreferencesTheme") }

@Composable
fun PreferencesTheme(content: @Composable () -> Unit) {
    val context = LocalContext.current
    val system = LocalConfiguration.current
    val prefs = remember(context) { DevicePreferences(context.applicationContext) }
    val config = remember(system, prefs.language, prefs.appearance) {
        Configuration(system).apply {
            prefs.language.tag?.let { setLocale(Locale.forLanguageTag(it)) }
            prefs.appearance.night?.let { uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or it }
        }
    }
    val local = remember(context, config) {
        ContextThemeWrapper(context, 0).apply { applyOverrideConfiguration(config) }
    }
    CompositionLocalProvider(
        LocalPreferences provides prefs, LocalConfiguration provides config, LocalContext provides local,
        // Dialogs create their own Android context. Keep their strings in the chosen app language.
        LocalTalosResources provides local.resources,
    ) { TalosTheme(content) }
}

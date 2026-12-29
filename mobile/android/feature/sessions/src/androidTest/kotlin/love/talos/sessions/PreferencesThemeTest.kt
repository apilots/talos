package love.talos.sessions

import android.content.Context
import android.content.ContextWrapper
import android.content.SharedPreferences
import androidx.compose.material3.Text
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.runtime.CompositionLocalProvider
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import java.util.UUID

class PreferencesThemeTest {
    @get:Rule val compose = createComposeRule()
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val key = UUID.randomUUID().toString()
    private val isolated = object : ContextWrapper(context) {
        override fun getApplicationContext(): Context = this
        override fun getSharedPreferences(name: String, mode: Int): SharedPreferences =
            context.getSharedPreferences(key, mode)
    }

    @After
    fun clean() {
        context.deleteSharedPreferences(key)
    }

    @Test
    fun savedLanguageAndAppearanceApplyOnFirstComposition() {
        DevicePreferences(isolated).apply {
            choose(Language.Chinese)
            choose(Appearance.Dark)
        }
        assertEquals(Appearance.Dark, DevicePreferences(isolated).appearance)
        lateinit var settings: DevicePreferences
        compose.setContent {
            CompositionLocalProvider(LocalContext provides isolated) {
                PreferencesTheme {
                    settings = LocalPreferences.current
                    val locale = LocalConfiguration.current.locales[0].language
                    Text(locale + " " + stringResource(R.string.pref_settings))
                }
            }
        }
        compose.onNodeWithText("zh 设置").assertIsDisplayed()
        compose.runOnIdle { settings.choose(Language.English) }
        compose.onNodeWithText("en Settings").assertIsDisplayed()
        assertEquals(Language.English, DevicePreferences(isolated).language)
    }
}

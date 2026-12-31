package love.talos.sessions

import android.content.Context
import android.content.ContextWrapper
import android.content.SharedPreferences
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.ui.graphics.Color
import love.talos.ui.TalosColors
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import love.talos.ui.stringResource
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.runtime.CompositionLocalProvider
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.*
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
                    androidx.compose.ui.window.Dialog(onDismissRequest = {}) {
                        Text("Dialog " + stringResource(R.string.pref_settings))
                    }
                }
            }
        }
        compose.onNodeWithText("zh 设置").assertIsDisplayed()
        compose.onNodeWithText("Dialog 设置").assertIsDisplayed()
        compose.runOnIdle { settings.choose(Language.English) }
        compose.onNodeWithText("en Settings").assertIsDisplayed()
        compose.waitUntil(5_000) { compose.onNodeWithText("Dialog Settings").isDisplayed() }
        compose.onNodeWithText("Dialog Settings").assertIsDisplayed()
        compose.onNodeWithText("Dialog 设置").assertDoesNotExist()
        assertEquals(Language.English, DevicePreferences(isolated).language)
    }

    @OptIn(ExperimentalMaterial3Api::class)
    @Test
    fun sheetUsesAppPaletteAndLanguageEvenWhenTheSystemDiffers() {
        DevicePreferences(isolated).apply {
            choose(Language.English)
            choose(Appearance.Light)
        }
        lateinit var settings: DevicePreferences
        compose.setContent {
            CompositionLocalProvider(LocalContext provides isolated) {
                PreferencesTheme {
                    settings = LocalPreferences.current
                    ModalBottomSheet(onDismissRequest = {}, containerColor = TalosColors.panel) {
                        val palette = when {
                            TalosColors.ink != MaterialTheme.colorScheme.onSurface -> "mismatch"
                            TalosColors.base != MaterialTheme.colorScheme.surface -> "mismatch"
                            TalosColors.base == Color.White -> "light"
                            else -> "dark"
                        }
                        Text("$palette " + stringResource(R.string.pref_settings))
                    }
                }
            }
        }
        compose.waitUntil(5_000) { compose.onNodeWithText("light Settings").isDisplayed() }
        compose.runOnIdle {
            settings.choose(Appearance.Dark)
            settings.choose(Language.Chinese)
        }
        compose.waitUntil(5_000) { compose.onNodeWithText("dark 设置").isDisplayed() }
        compose.onNodeWithText("light Settings").assertDoesNotExist()
    }

    @Test
    fun policyKeepsConfirmedChoiceUntilReloadAndHidesControlsOnDeniedWrite() {
        var confirmed = FollowUpRoute.QUEUE
        var writes = 0
        val gateway = object : WorkspaceTestGateway() {
            override suspend fun checkConnections() = Unit
            override suspend fun preferencesComputers() = emptyList<Computer>()
            override suspend fun sessionMessageSendPolicy() = confirmed
            override suspend fun setFollowUpPolicy(route: FollowUpRoute, previous: FollowUpRoute?) {
                assertEquals(confirmed, previous)
                when (++writes) {
                    1 -> throw TalosException(TalosException.Reason.NETWORK)
                    2 -> confirmed = route
                    else -> throw TalosException(TalosException.Reason.UNAUTHORIZED)
                }
            }
        }
        DevicePreferences(isolated).choose(Language.English)
        lateinit var settings: DevicePreferences
        compose.setContent {
            CompositionLocalProvider(LocalContext provides isolated) {
                PreferencesTheme {
                    settings = LocalPreferences.current
                    PreferencesScreen(gateway, "Mac", "Alex", {}, {}, {}, openSettings = true)
                }
            }
        }
        compose.onNodeWithText("Messages during a task").performScrollTo().performClick()
        compose.onNodeWithText("Steer the current task").performScrollTo().performClick()
        compose.onNodeWithText("Could not confirm", substring = true).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Queue messages").assertIsSelected().assertIsNotEnabled()
        compose.runOnIdle { settings.choose(Language.Chinese) }
        compose.onNodeWithText("排队发送").assertIsSelected().assertIsNotEnabled()
        compose.onNodeWithText("重新读取设置").performScrollTo().performClick()
        compose.onNodeWithText("引导当前任务").assertIsEnabled().performScrollTo().performClick()
        compose.onNodeWithText("引导当前任务").assertIsSelected()
        compose.onNodeWithText("排队发送").performScrollTo().performClick()
        compose.onNodeWithText("无权限").assertIsDisplayed()
        compose.onNodeWithText("引导当前任务").assertDoesNotExist()
        compose.onNodeWithText("重新读取设置").performScrollTo().performClick()
        compose.onNodeWithText("引导当前任务").assertIsSelected()
        compose.runOnIdle { assertEquals(3, writes) }
    }
}

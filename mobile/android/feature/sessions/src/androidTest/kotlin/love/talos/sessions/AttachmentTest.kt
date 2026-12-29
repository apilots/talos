package love.talos.sessions

import android.graphics.Bitmap
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import love.talos.sdk.Attachment
import love.talos.sdk.AttachmentPage
import love.talos.sdk.SessionFileCategory
import love.talos.sdk.SessionFileItem
import love.talos.sdk.SessionFilesPage
import org.junit.Rule
import org.junit.Test
import java.io.ByteArrayOutputStream

class AttachmentTest {
    @get:Rule val compose = createComposeRule()

    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private val note = Attachment("note", "notes.md", "text/markdown", 3)

    @Test
    fun photosSwipeAndOpenAtCurrentPageAndDocumentShowsContent() {
        val files = listOf(Attachment("one", "a.png", "image/png"), Attachment("two", "b.png", "image/png"), note)
        val image = ByteArrayOutputStream().apply {
            Bitmap.createBitmap(4, 4, Bitmap.Config.ARGB_8888).compress(Bitmap.CompressFormat.PNG, 100, this)
        }.toByteArray()
        compose.setContent {
            MessageAttachments(
                files.map { Attachment(it.id) },
                loadAttachment = { if (it.isImage) image else "- [x] abc".toByteArray() },
                resolveAttachment = { id -> files.first { it.id == id } },
            )
        }
        compose.onNodeWithContentDescription(context.getString(R.string.attach_preview, "a.png"))
            .performTouchInput { swipeLeft() }
        compose.onNodeWithContentDescription(context.getString(R.string.attach_preview, "b.png")).performClick()
        compose.onNodeWithText("b.png").assertIsDisplayed()
        compose.onNodeWithContentDescription(context.getString(R.string.attach_close)).performClick()
        compose.onNodeWithText(note.filename).performClick()
        compose.onNodeWithText("☑").assertIsDisplayed()
        compose.onNodeWithText("abc").assertIsDisplayed()
    }

    @Test
    fun stagedFileEnablesSendAndPickerOffersSystemSources() {
        compose.setContent {
            var files by remember { mutableStateOf(listOf(note)) }
            ChatComposer(
                draft = "", provider = "kernel", sending = false, hasPendingMessage = false,
                running = false, canSend = true, onDraft = {}, onSend = {},
                attachments = files, uploadAttachment = { _, _ -> note }, loadAttachment = { byteArrayOf() },
                computerFiles = { AttachmentPage(listOf(note), null) },
                resolveAttachment = { note }, onAttach = { files = files + it }, onRemoveAttachment = { files = files - it }, onUploadBusy = {},
            )
        }
        val send = compose.onNodeWithContentDescription(context.getString(R.string.chat_send))
        send.assertIsEnabled()
        compose.onNodeWithContentDescription(context.getString(R.string.attach_remove, note.filename)).performClick()
        send.assertIsNotEnabled()
        compose.onNodeWithContentDescription(context.getString(R.string.attach_add)).performClick()
        listOf(R.string.attach_photos, R.string.attach_camera, R.string.attach_files, R.string.attach_computer).forEach {
            compose.onNodeWithText(context.getString(it)).assertIsDisplayed()
        }
        compose.onNodeWithText(context.getString(R.string.attach_computer)).performClick()
        compose.onNodeWithText(note.filename).performClick()
        send.assertIsEnabled()
    }

    @Test
    fun sessionFilesRetryOnlyTheFailedFeedAndKeepPagesWhenFiltering() {
        var failed = false
        compose.setContent {
            SessionFilesSheet(
                sessionFiles = { source, cursor ->
                    when {
                        source == SessionFileCategory.PUBLISHED && !failed -> {
                            failed = true
                            throw java.io.IOException()
                        }
                        source == SessionFileCategory.PUBLISHED ->
                            SessionFilesPage(listOf(SessionFileItem(source, note, 42)), null)
                        cursor == null -> SessionFilesPage(emptyList(), "more")
                        else -> SessionFilesPage(listOf(SessionFileItem(source, note.copy("two", "two.md"), 30)), null)
                    }
                },
                loadAttachment = { "abc".toByteArray() },
                resolveAttachment = { note },
                onDismiss = {},
            )
        }
        compose.onNodeWithText(context.getString(R.string.chat_retry)).performClick()
        compose.onNodeWithText("notes.md").assertIsDisplayed()
        compose.onNodeWithText(context.getString(R.string.session_files_more)).performClick()
        compose.onNodeWithText("two.md").assertIsDisplayed()
        compose.onNodeWithText(context.getString(R.string.session_files_uploads)).performClick()
        compose.onNodeWithText("notes.md").assertDoesNotExist()
        compose.onNodeWithText("two.md").assertIsDisplayed()
    }
}

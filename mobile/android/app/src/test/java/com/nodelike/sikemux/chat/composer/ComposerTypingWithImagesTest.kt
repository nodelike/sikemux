package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.ui.text.TextRange
import com.nodelike.sikemux.core.ChatDraft
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.ShowcaseConnection
import com.nodelike.sikemux.core.ShowcaseWorld
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import uniffi.sikemux_mobile.CoreEvent
import uniffi.sikemux_mobile.CoreListener
import java.io.File

class ComposerTypingWithImagesTest {
    @TempDir
    lateinit var folder: File

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)

    private object QuietListener : CoreListener {
        override fun events(events: List<CoreEvent>) = Unit

        override fun closed() = Unit
    }

    @AfterEach
    fun stop() = scope.cancel()

    private fun picture(id: String) = Attachment(id, AttachmentKind.Image, "$id.png", "image/png", "/phone/$id.png", 10)

    private fun draft(
        held: () -> ChatDraft? = { null },
        live: () -> ShowcaseConnection? = { null },
    ) = ComposerDraft("core", "agent", scope, DraftStore(folder), held, live).apply {
        ioDispatcher = Dispatchers.Unconfined
    }

    private fun bindField(draft: ComposerDraft): Pair<TextFieldState, DraftInput> {
        val field = TextFieldState(draft.text)
        val input = DraftInput(draft)
        draft.onExternalEdit = { next, caret ->
            if (field.text.toString() != next) {
                field.edit {
                    replace(0, length, next)
                    selection = TextRange((caret ?: length).coerceIn(0, length))
                }
            }
        }
        return field to input
    }

    private fun typeChar(
        field: TextFieldState,
        input: DraftInput,
        ch: Char,
    ) {
        field.edit {
            val at = selection.end.coerceIn(0, length)
            replace(at, at, ch.toString())
            selection = TextRange(at + 1)
            with(input) { transformInput() }
        }
    }

    private fun renderOutput(
        raw: String,
        output: PillOutput,
    ): String {
        val preview = TextFieldState(raw)
        preview.edit { with(output) { transformOutput() } }
        return preview.text.toString()
    }

    @Test
    fun `fast typing with attached images keeps PillOutput stable and transforms every keystroke`() {
        val draft = draft()
        val (field, input) = bindField(draft)
        val output = PillOutput(draft)
        val initialVersion = draft.externalVersion

        draft.attach(listOf(picture("a"), picture("b")))
        val afterAttachVersion = draft.externalVersion
        assertEquals("[Image #1] [Image #2] ", field.text.toString())
        assertEquals(initialVersion + 1, afterAttachVersion)

        val phrase = "fast typing with images must never swallow characters"
        val typedSoFar = StringBuilder()
        for (ch in phrase) {
            typeChar(field, input, ch)
            typedSoFar.append(ch)
            assertEquals(output, PillOutput(draft))
            assertEquals(afterAttachVersion, draft.externalVersion)
            assertEquals("[Image #1] [Image #2] $typedSoFar", draft.text)
            assertEquals(
                "\u2009Image 1\u2009 \u2009Image 2\u2009 $typedSoFar",
                renderOutput(field.text.toString(), output),
            )
        }
        assertEquals(2, draft.attachments.size)
    }

    @Test
    fun `concurrent image attach during fast typing preserves every character and image`() {
        val draft = draft()
        val (field, input) = bindField(draft)

        for (ch in "hello") typeChar(field, input, ch)
        draft.attach(listOf(picture("a")), caret = field.selection.min)
        for (ch in "world") typeChar(field, input, ch)
        draft.attach(listOf(picture("b")), caret = field.selection.min)
        for (ch in "done") typeChar(field, input, ch)

        assertEquals("hello [Image #1] world [Image #2] done", draft.text)
        assertEquals("hello [Image #1] world [Image #2] done", field.text.toString())
        assertEquals(listOf("a", "b"), draft.attachments.map { it.id })
    }

    @Test
    fun `fast typing continues cleanly while images are uploading`() {
        val draft = draft()
        val (field, input) = bindField(draft)
        draft.attach(listOf(picture("a")))
        draft.patch("a") { it.copy(upload = Upload.Sending) }
        assertTrue(draft.uploading)

        val versionWhileUploading = draft.externalVersion
        for (ch in "typing while uploading") typeChar(field, input, ch)

        assertEquals("[Image #1] typing while uploading", draft.text)
        assertEquals("[Image #1] typing while uploading", field.text.toString())
        assertEquals(versionWhileUploading, draft.externalVersion)
        assertEquals(listOf("a"), draft.attachments.map { it.id })
    }

    @Test
    fun `saveNow followed by takeIn with stale non-null host rev does not wipe typed text`() =
        runBlocking {
            var hostDraft: ChatDraft? = ChatDraft(text = "[Image #1] ", extra = null, rev = 10L)
            val connection =
                ShowcaseConnection(
                    world =
                        ShowcaseWorld(
                            paired = emptyList(),
                            viewsByCore = emptyMap(),
                            hostJsonByCore = emptyMap(),
                            calls = mapOf(PhoneCall.SetDraft.method to "null"),
                        ),
                    core = "core",
                    listener = QuietListener,
                    scope = scope,
                    dispatcher = Dispatchers.Unconfined,
                )
            val draft = draft(held = { hostDraft }, live = { connection })
            val (field, input) = bindField(draft)

            draft.attach(listOf(picture("a")))
            val versionAfterAttach = draft.externalVersion
            for (ch in "typed after attach") typeChar(field, input, ch)

            // Host still carries stale rev 10 from an earlier save when this saveNow() completes.
            assertTrue(draft.saveNow())
            assertEquals("[Image #1] typed after attach", draft.text)
            assertEquals("[Image #1] typed after attach", field.text.toString())
            assertEquals(versionAfterAttach, draft.externalVersion)

            // Out-of-order older rev is ignored.
            hostDraft = ChatDraft(text = "stale older", extra = null, rev = 9L)
            draft.takeIn()
            assertEquals("[Image #1] typed after attach", draft.text)

            // A genuinely newer remote revision from another client is taken in.
            hostDraft = ChatDraft(text = "from mac", extra = null, rev = 12L)
            draft.takeIn()
            assertEquals("from mac", draft.text)
            assertEquals("from mac", field.text.toString())
        }

    @Test
    fun `typing opening bracket before attached image keeps image and shifts token`() {
        val draft = draft()
        val (field, input) = bindField(draft)
        draft.attach(listOf(picture("a")))
        field.edit { selection = TextRange(0) }

        typeChar(field, input, '[')

        assertEquals("[[Image #1] ", draft.text)
        assertEquals(listOf("a"), draft.attachments.map { it.id })
        assertEquals(1, draft.tokens.size)
        assertEquals(1..11, draft.tokens.single().start..draft.tokens.single().end)
    }

    @Test
    fun `new chat fast typing with concurrent image attach keeps every character and tag`() {
        val state = NewChatState("core", scope, DraftStore(folder)) { null }
        val field = TextFieldState("")
        state.onExternalEdit = { next ->
            if (field.text.toString() != next.text) {
                field.edit {
                    replace(0, length, next.text)
                    selection = TextRange(next.selection.end.coerceIn(0, length))
                }
            }
        }

        fun typeNewChat(ch: Char) {
            field.edit {
                val at = selection.end.coerceIn(0, length)
                replace(at, at, ch.toString())
                selection = TextRange(at + 1)
                state.syncFromField(asCharSequence().toString(), selection)
            }
        }

        for (ch in "check") typeNewChat(ch)
        state.attach(listOf(picture("a")))
        for (ch in "this fast") typeNewChat(ch)

        assertEquals("check [Image #1] this fast", state.draft.text)
        assertEquals("check [Image #1] this fast", field.text.toString())
        assertEquals(listOf("a"), state.attachments.map { it.id })
    }

    @Test
    fun `keep preserves unsaved draft text and mid-upload image attachment across navigation`() {
        val imageFile = File(folder, "shot.png").apply { writeBytes(byteArrayOf(1, 2, 3, 4)) }
        val localImage = Attachment("img-1", AttachmentKind.Image, "shot.png", "image/png", imageFile.absolutePath, 4)

        val first = draft()
        first.attach(listOf(localImage))
        first.patch("img-1") { it.copy(upload = Upload.Sending) }
        first.write("${first.text}look at this before leaving")
        first.keep()

        val reopened = draft()
        assertEquals("[Image #1] look at this before leaving", reopened.text)
        assertEquals(listOf("img-1"), reopened.attachments.map { it.id })
        assertEquals(null, reopened.attachments.single().upload)
        assertEquals(1, reopened.tokens.size)
        assertEquals(Mentions.IMAGE + "img-1", reopened.tokens.single().id)
    }

    @Test
    fun `ephemeral draft inserts inline image pill clears on send and restores on failure`() {
        val draft = ephemeralComposerDraft(scope)
        val (field, input) = bindField(draft)

        for (ch in "see ") typeChar(field, input, ch)
        draft.attach(listOf(picture("art-1")), caret = field.selection.min)

        assertEquals("see [Image #1] ", draft.text)
        assertEquals(listOf("art-1"), draft.attachments.map { it.id })
        assertEquals(listOf("Image 1"), draft.tokens.map { it.label })

        val heldText = draft.text
        val heldTokens = draft.tokens
        val heldAttachments = draft.attachments
        draft.clear()

        assertEquals("", draft.text)
        assertEquals("", field.text.toString())
        assertTrue(draft.attachments.isEmpty())
        assertTrue(draft.tokens.isEmpty())

        draft.putBack(listOf(heldText), heldAttachments, heldTokens)
        assertEquals("see [Image #1] ", draft.text)
        assertEquals("see [Image #1] ", field.text.toString())
        assertEquals(listOf("art-1"), draft.attachments.map { it.id })
        assertEquals(listOf("Image 1"), draft.tokens.map { it.label })
    }
}

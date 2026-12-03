package com.nodelike.sikemux.chat.composer

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File

class ComposerMentionsTest {
    @TempDir
    lateinit var folder: File

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)

    @AfterEach
    fun stop() = scope.cancel()

    private fun draft() = ComposerDraft("core", "agent", scope, DraftStore(folder), { null }, { null })

    private fun picture(id: String) = Attachment(id, AttachmentKind.Image, "$id.png", "image/png", "/phone/$id.png", 10)

    @Test
    fun `a trigger at the end of the words asks for a name unless a chip starts there`() {
        assertEquals(Typed(Trigger.Agents, 4, "ka"), Mentions.typed("ask @ka", emptyList()))
        assertEquals(Typed(Trigger.Files, 0, ""), Mentions.typed("+", emptyList()))
        assertNull(Mentions.typed("mail a@b", emptyList()))
        assertNull(Mentions.typed("ask @ka", listOf(TextToken(4, 7, "agent:1"))))
        assertNull(Mentions.typed("ask @ka now", emptyList()))
    }

    @Test
    fun `deleting into a chip takes the whole chip, and typing before one moves it`() {
        val chip = listOf(TextToken(4, 10, "agent:a1", "@Kabuto"))
        val cut = Mentions.edit("ask @Kabut now", "ask @Kabu now", listOf(TextToken(4, 10, "agent:a1")))
        assertEquals("ask  now", cut.text)
        assertTrue(cut.tokens.isEmpty())
        val moved = Mentions.edit("ask @Kabut", "so ask @Kabut", chip)
        assertEquals(listOf(TextToken(7, 13, "agent:a1", "@Kabuto")), moved.tokens)
    }

    @Test
    fun `chips keep their place through the host's byte offsets`() {
        val text = "héllo 🙂 @Kabuto"
        val tokens = listOf(TextToken(9, 16, "agent:a1", "@Kabuto"))
        assertEquals(tokens, Mentions.tokens(text, Mentions.kept(text, tokens)))
    }

    @Test
    fun `removing an image tag counts the later ones down`() {
        assertEquals("a  b [Image #1]", ImageTags.removing(1, "a [Image #1] b [Image #2]"))
        assertEquals(listOf("image:1"), ImageTags.tokens("[Image #1] [Image #3]", 2).map { it.id })
        assertEquals("look [Image #1] [Image #2] ", ImageTags.written("look", null, listOf(1, 2)))
    }

    @Test
    fun `attached pictures are tagged in the words without running into them`() {
        val draft = draft()
        draft.write("see")
        draft.attach(listOf(picture("a"), picture("b")))
        assertEquals("see [Image #1] [Image #2] ", draft.text)
        val spans = draft.tokens.map { draft.text.substring(it.start, it.end) }
        assertEquals(listOf("[Image #1]", "[Image #2]"), spans)
        assertTrue(draft.tokens.zipWithNext().all { (a, b) -> a.end < b.start })
    }

    @Test
    fun `deleting a picture's tag takes the picture off and renumbers the rest`() {
        val draft = draft()
        draft.attach(listOf(picture("a"), picture("b")))
        val first = draft.tokens.first()
        draft.write(draft.text.removeRange(first.end - 1, first.end))
        assertEquals(listOf("b"), draft.attachments.map { it.id })
        assertEquals("[Image #1]", draft.text.trim())
        assertEquals(listOf("Image 1"), draft.tokens.map { it.label })
    }

    @Test
    fun `a mention replaces the word that asked for it`() {
        val draft = draft()
        draft.write("ask @ka")
        draft.mention(4, "@Kabuto", id = "agent:a1", label = "@Kabuto")
        assertEquals("ask @Kabuto ", draft.text)
        assertEquals(listOf(TextToken(4, 11, "agent:a1", "@Kabuto")), draft.tokens)
        val named = Mentions.outgoing(draft.text, draft.tokens, emptyMap())
        assertEquals("sikemux://agent/a1", named.context.single().uri)
    }

    @Test
    fun `the draft holds at most the files a message takes`() {
        val draft = draft()
        val notice = draft.attach((1..40).map { picture("p$it") })
        assertEquals(32, draft.attachments.size)
        assertEquals("a message takes at most 32 files", notice)
    }

    @Test
    fun `typing via syncFromField does not bump externalVersion while external edits do`() {
        val draft = draft()
        val start = draft.externalVersion
        draft.syncFromField("h")
        draft.syncFromField("he")
        draft.syncFromField("hello")
        assertEquals("hello", draft.text)
        assertEquals(start, draft.externalVersion)

        draft.write("")
        assertEquals("", draft.text)
        assertEquals(start + 1, draft.externalVersion)
    }

    @Test
    fun `takeIn does not wipe a local draft when host still reports null draft`() {
        val draft = draft()
        draft.putBack(listOf("typed before host echo"), emptyList())
        // Simulate edits == 0 right after save() completes while host view has not arrived yet.
        draft.takeIn()
        assertEquals("typed before host echo", draft.text)
    }
}

package com.nodelike.sikemux.chat.composer

import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.QueuedMessageParams
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File

class OutboxTest {
    private class FakeLink : OutboxLink {
        override var isOpen = true
        val prompts = mutableListOf<String>()
        var refuse: String? = null
        var failWith: Exception? = null
        val gates = mutableMapOf<String, CompletableDeferred<Unit>>()

        override suspend fun put(file: Attachment): String {
            gates[file.id]?.await()
            return "/host/${file.name}"
        }

        override suspend fun prompt(
            messageId: String,
            text: String,
            paths: List<String>,
            context: List<ChatContext>,
        ) {
            failWith?.let { throw it }
            refuse?.let { throw IllegalStateException(it) }
            prompts += text
        }

        override suspend fun steer(
            ids: List<String>,
            message: QueuedMessageParams,
        ) = Unit
    }

    @TempDir
    lateinit var folder: File

    private val link = FakeLink()
    private var shown = emptySet<String>()

    private fun CoroutineScope.outbox() =
        Outbox("core", "agent", this, OutboxStore(folder), { link }, { OutboxChat(shown, emptyList(), false) })

    private fun picture(id: String) = Attachment(id, AttachmentKind.Image, "$id.png", "image/png", "/phone/$id.png", 10)

    @Test
    fun `a message shows at once and leaves once the host shows it`() =
        runBlocking {
            val outbox = outbox()
            outbox.deliver("hello", emptyList())
            val row = outbox.rows.single()
            assertEquals(row.id, row.promptId)
            outbox.sent()
            assertEquals(listOf("hello"), link.prompts)
            shown = setOf(row.id)
            outbox.settle()
            assertTrue(outbox.rows.isEmpty())
        }

    @Test
    fun `messages reach the host in the order sent however long their files take`() =
        runBlocking {
            val outbox = outbox()
            val slow = CompletableDeferred<Unit>()
            link.gates["big"] = slow
            outbox.deliver("first", listOf(picture("big")))
            outbox.deliver("second", emptyList())
            yield()
            slow.complete(Unit)
            outbox.sent()
            assertEquals(listOf("first", "second"), link.prompts)
        }

    @Test
    fun `a waiting message outlives the app and is not sent twice`() =
        runBlocking {
            outbox().deliver("kept", emptyList(), waiting = true)
            outbox().deliver("also kept", emptyList(), waiting = true)
            val restored = outbox()
            assertEquals(2, restored.rows.size)
            shown = setOf(restored.rows.first().id)
            restored.pushWaiting()
            restored.sent()
            assertEquals(listOf("also kept"), link.prompts)
        }

    @Test
    fun `a refused message is marked failed, kept, and goes on retry`() =
        runBlocking {
            link.refuse = "agent is gone"
            val outbox = outbox()
            outbox.deliver("try", emptyList())
            outbox.sent()
            val id = outbox.rows.single().id
            assertEquals(Upload.Failed, outbox.unsent.getValue(id).state)
            assertEquals(1, OutboxStore(folder).load("core", "agent").count { it.failed })
            link.refuse = null
            outbox.retry(id)
            outbox.sent()
            assertEquals(listOf("try"), link.prompts)
            assertTrue(outbox.unsent.isEmpty())
            assertTrue(OutboxStore(folder).load("core", "agent").isEmpty())
        }

    @Test
    fun `a message sent while the host is away waits for it`() =
        runBlocking {
            link.isOpen = false
            val outbox = outbox()
            outbox.deliver("later", emptyList())
            outbox.sent()
            assertTrue(outbox.waiting)
            assertTrue(link.prompts.isEmpty())
            link.isOpen = true
            outbox.pushWaiting()
            outbox.sent()
            assertEquals(listOf("later"), link.prompts)
        }

    @Test
    fun `a message that hits a transport error before disconnect waits and flushes on reconnect`() =
        runBlocking {
            link.isOpen = true
            link.failWith =
                HostCallError.Transport("error sending request for url (https://relay.sikemux.com): dns error")
            val outbox = outbox()
            outbox.deliver("hold me", emptyList())
            outbox.sent()
            assertTrue(outbox.waiting)
            assertTrue(link.prompts.isEmpty())
            val id = outbox.rows.single().id
            assertEquals(Upload.Sending, outbox.unsent.getValue(id).state)

            link.failWith = null
            outbox.pushWaiting()
            outbox.sent()
            assertEquals(listOf("hold me"), link.prompts)
        }

    @Test
    fun `forgetting the host drops what was still to send`() =
        runBlocking {
            val outbox = outbox()
            outbox.deliver("gone", emptyList(), waiting = true)
            outbox.clearAll()
            assertTrue(outbox.rows.isEmpty())
            assertTrue(OutboxStore(folder).load("core", "agent").isEmpty())
            outbox.pushWaiting()
            outbox.sent()
            assertTrue(link.prompts.isEmpty())
        }
}

package com.nodelike.sikemux.stash

import com.nodelike.sikemux.auth.AccountProblem
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File

class StashStoreTest {
    @TempDir
    lateinit var dir: File

    private class Server(
        var items: List<StashItem>,
        var reachable: Boolean = true,
    ) : StashServer {
        override suspend fun list(cursor: String?): StashList {
            if (!reachable) throw AccountProblem(null, null, AccountProblem.OFFLINE)
            val page = if (cursor == null) items.take(1) else items.drop(1)
            return StashList(page, seenAt = null, cursor = if (cursor == null && items.size > 1) "next" else null)
        }

        override suspend fun take(id: String) = Unit

        override suspend fun remove(id: String) = Unit

        override suspend fun see(at: String): String = at
    }

    private fun item(id: String) =
        StashItem(
            id = id,
            kind = StashKind.Text,
            text = id,
            createdAt = "2026-11-30T10:00:00Z",
        )

    private fun store(server: StashServer) =
        StashStore(server, File(dir, "stash.json"), File(dir, "downloads"), CoroutineScope(Dispatchers.Unconfined))

    @Test
    fun theLastReadShowsAtOnceAfterARestartAndWhileOffline() =
        runBlocking {
            val server = Server(listOf(item("a"), item("b")))
            store(server).refresh()
            server.reachable = false
            val again = store(server)
            assertEquals(listOf("a", "b"), again.stash.value.items.map { it.id })
            again.refresh()
            assertEquals(StashPhase.OFFLINE, again.stash.value.phase)
            assertEquals(listOf("a", "b"), again.stash.value.items.map { it.id })
        }

    @Test
    fun filesForItemsNoLongerInTheStashAreCleared() =
        runBlocking {
            val server = Server(listOf(item("a"), item("b")))
            val store = store(server)
            store.downloadFolder("a").mkdirs()
            store.downloadFolder("b").mkdirs()
            server.items = listOf(item("a"))
            store.refresh()
            assertTrue(store.downloadFolder("a").exists())
            assertFalse(store.downloadFolder("b").exists())
        }

    @Test
    fun takenItemsStayGoneAfterARestart() =
        runBlocking {
            val server = Server(listOf(item("a"), item("b")))
            store(server).apply {
                refresh()
                take(listOf("a"))
            }
            assertEquals(listOf("b"), store(server).stash.value.items.map { it.id })
        }

    @Test
    fun signingOutForgetsWhatWasKeptAndBroughtDown() =
        runBlocking {
            val store = store(Server(listOf(item("a"))))
            store.refresh()
            store.downloadFolder("a").mkdirs()
            store.forget()
            assertTrue(store.stash.value.items.isEmpty())
            assertFalse(File(dir, "stash.json").exists())
            assertFalse(store.downloads.exists())
            assertTrue(store(Server(emptyList())).stash.value.items.isEmpty())
        }
}

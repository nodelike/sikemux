package com.nodelike.sikemux.artifacts

import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.KeptView
import com.nodelike.sikemux.core.ListedPage
import com.nodelike.sikemux.core.PageHtml
import com.nodelike.sikemux.core.PageShare
import com.nodelike.sikemux.core.PagesParams
import com.nodelike.sikemux.core.SharePageParams
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File

class ArtifactStoreTest {
    private class FakeSource : ArtifactSource {
        var pages: List<ListedPage> = emptyList()
        var html: String = "<p>one</p>"
        var versions: Long = 1
        var hang: CompletableDeferred<Unit>? = null
        var failList = false
        var lists = 0
        var reads = 0

        override suspend fun list(
            core: String,
            params: PagesParams,
        ): List<ListedPage> {
            lists++
            if (failList) throw HostCallError.Transport("offline")
            return pages
        }

        override suspend fun read(
            core: String,
            id: String,
            timeoutMs: Long,
        ): PageHtml {
            reads++
            hang?.await()
            return PageHtml(html = html, page = listed(id, versions))
        }

        override suspend fun pin(
            core: String,
            id: String,
            pinned: Boolean,
        ) = Unit

        override suspend fun share(
            core: String,
            params: SharePageParams,
        ): PageShare = PageShare(url = "https://example.test/x", expiresAt = 0, anyone = params.anyone)

        override suspend fun stopShare(
            core: String,
            id: String,
        ) = Unit
    }

    private val key = ArtifactListKey(CORE, project = "/p")

    private fun <T> withStore(
        dir: File,
        source: FakeSource,
        readTimeoutMs: Long = 25_000,
        block: suspend (ArtifactStore, KeptView) -> T,
    ): T =
        runBlocking {
            val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
            try {
                val kept =
                    KeptView(cacheRoot = dir, scope = scope, ioDispatcher = Dispatchers.Unconfined, swrSaveDelayMs = 0)
                block(ArtifactStore(source, kept, scope, staleMs = 0, readTimeoutMs = readTimeoutMs), kept)
            } finally {
                scope.cancel()
            }
        }

    @Test
    fun `cached list shows at once from disk before the host answers`(
        @TempDir dir: File,
    ) {
        val source = FakeSource().apply { pages = listOf(listed("a", 1), listed("b", 1)) }
        withStore(dir, source) { store, kept ->
            store.load(key)
            kept.flush()
        }
        val offline = FakeSource().apply { failList = true }
        withStore(dir, offline) { store, _ ->
            store.load(key)
            val shown = store.lists.value[key]
            assertEquals(listOf("a", "b"), shown?.items?.map { it.id })
            assertEquals("offline", shown?.problem)
        }
    }

    @Test
    fun `unchanged payload keeps the same list instance`(
        @TempDir dir: File,
    ) {
        val source = FakeSource().apply { pages = listOf(listed("a", 1)) }
        withStore(dir, source) { store, _ ->
            store.load(key)
            val first = store.lists.value[key]
            store.load(key, force = true)
            assertSame(first, store.lists.value[key])
            assertEquals(2, source.lists)
            source.pages = listOf(listed("a", 2))
            store.load(key, force = true)
            assertEquals(2L, store.lists.value[key]?.items?.single()?.versions)
        }
    }

    @Test
    fun `cached html shows at once and the same versions skip the read`(
        @TempDir dir: File,
    ) {
        val source = FakeSource()
        withStore(dir, source) { store, kept ->
            store.open(CORE, "a", 1)
            kept.flush()
        }
        val again = FakeSource()
        withStore(dir, again) { store, _ ->
            store.open(CORE, "a", 1)
            assertEquals(ArtifactPage.Ready("<p>one</p>", 1), store.page(CORE, "a").value)
            assertEquals(0, again.reads)
        }
    }

    @Test
    fun `same html never emits a new page`(
        @TempDir dir: File,
    ) {
        val source = FakeSource()
        withStore(dir, source) { store, _ ->
            store.open(CORE, "a", null)
            val first = store.page(CORE, "a").value
            store.open(CORE, "a", null)
            assertSame(first, store.page(CORE, "a").value)
            assertEquals(2, source.reads)
            source.html = "<p>two</p>"
            source.versions = 2
            store.open(CORE, "a", null)
            assertEquals(ArtifactPage.Ready("<p>two</p>", 2), store.page(CORE, "a").value)
        }
    }

    @Test
    fun `a read past the timeout fails and retries`(
        @TempDir dir: File,
    ) {
        val source = FakeSource().apply { hang = CompletableDeferred() }
        withStore(dir, source, readTimeoutMs = 50) { store, _ ->
            store.open(CORE, "a", 1)
            assertEquals(ArtifactPage.Failed(ArtifactWords.TIMED_OUT), store.page(CORE, "a").value)
            source.hang = null
            store.open(CORE, "a", null)
            assertEquals(ArtifactPage.Ready("<p>one</p>", 1), store.page(CORE, "a").value)
        }
    }

    private companion object {
        const val CORE = "core-1"

        fun listed(
            id: String,
            versions: Long,
        ) = ListedPage(id = id, title = "Page $id", shownAt = 100, versions = versions, life = "goes", at = 9_999)
    }
}

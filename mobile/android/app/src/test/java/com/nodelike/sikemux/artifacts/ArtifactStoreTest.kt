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
        var title: String = "Page a"
        var shownAt: Long = 100
        var hang: CompletableDeferred<Unit>? = null
        var failList = false
        var lists = 0
        var reads = 0
        var checks = 0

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
            return PageHtml(html = html, page = current(id))
        }

        override suspend fun latest(
            core: String,
            id: String,
        ): ListedPage {
            checks++
            return current(id)
        }

        fun current(id: String) = listed(id, versions).copy(title = title, shownAt = shownAt)

        fun overwrite() {
            title = "Second"
            html = "<p>two</p>"
            versions = 2
            shownAt = 200
        }

        override suspend fun pin(
            core: String,
            id: String,
            pinned: Boolean,
        ) = Unit

        override suspend fun share(
            core: String,
            params: SharePageParams,
        ): PageShare = PageShare(url = "https://example.test/x", expiresAt = 0, anyone = true)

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
    fun `cached html shows at once and an unchanged artifact is not read again`(
        @TempDir dir: File,
    ) {
        val source = FakeSource()
        withStore(dir, source) { store, kept ->
            store.open(CORE, "a")
            kept.flush()
        }
        val again = FakeSource()
        withStore(dir, again) { store, _ ->
            store.open(CORE, "a")
            assertEquals(ArtifactPage.Ready("<p>one</p>", 100), store.page(CORE, "a").value)
            assertEquals(1, again.checks)
            assertEquals(0, again.reads)
        }
    }

    @Test
    fun `same html never emits a new page`(
        @TempDir dir: File,
    ) {
        val source = FakeSource()
        withStore(dir, source) { store, _ ->
            store.open(CORE, "a")
            val first = store.page(CORE, "a").value
            store.open(CORE, "a")
            assertSame(first, store.page(CORE, "a").value)
            assertEquals(1, source.reads)
            source.overwrite()
            store.open(CORE, "a")
            assertEquals(ArtifactPage.Ready("<p>two</p>", 200), store.page(CORE, "a").value)
        }
    }

    @Test
    fun `an artifact overwritten in place opens as its new version while the cached list is still old`(
        @TempDir dir: File,
    ) {
        val source = FakeSource()
        source.pages = listOf(source.current("a"))
        withStore(dir, source) { store, kept ->
            store.load(key)
            store.open(CORE, "a")
            kept.flush()
        }
        source.overwrite()
        withStore(dir, source) { store, _ ->
            source.failList = true
            store.load(key)
            assertEquals("Page a", store.byId.value["$CORE/a"]?.title)
            store.open(CORE, "a")
            assertEquals("<p>two</p>", (store.page(CORE, "a").value as ArtifactPage.Ready).html)
            assertEquals("Second", store.byId.value["$CORE/a"]?.title)
        }
    }

    @Test
    fun `a read past the timeout fails and retries`(
        @TempDir dir: File,
    ) {
        val source = FakeSource().apply { hang = CompletableDeferred() }
        withStore(dir, source, readTimeoutMs = 50) { store, _ ->
            store.open(CORE, "a")
            assertEquals(ArtifactPage.Failed(ArtifactWords.TIMED_OUT), store.page(CORE, "a").value)
            source.hang = null
            store.open(CORE, "a")
            assertEquals(ArtifactPage.Ready("<p>one</p>", 100), store.page(CORE, "a").value)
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

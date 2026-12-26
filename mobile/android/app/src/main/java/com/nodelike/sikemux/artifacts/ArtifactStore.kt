package com.nodelike.sikemux.artifacts

import android.webkit.WebResourceResponse
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.KeptView
import com.nodelike.sikemux.core.ListedPage
import com.nodelike.sikemux.core.PageShare
import com.nodelike.sikemux.core.PageVersions
import com.nodelike.sikemux.core.PagesParams
import com.nodelike.sikemux.core.SharePageParams
import com.nodelike.sikemux.core.problemOf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

@Serializable
private data class CachedHtml(
    val html: String,
    val shownAt: Long = 0L,
    val lazyAssets: Boolean = false,
    val desk: String? = null,
)

@Stable
class ArtifactStore(
    private val source: ArtifactSource,
    private val kept: KeptView,
    private val scope: CoroutineScope,
    private val chunkCache: ArtifactChunkCache? = null,
    private val clockMs: () -> Long = System::currentTimeMillis,
    private val staleMs: Long = STALE_MS,
    private val readTimeoutMs: Long = READ_TIMEOUT_MS,
) {
    private val _lists = MutableStateFlow<Map<ArtifactListKey, ArtifactList>>(emptyMap())
    val lists: StateFlow<Map<ArtifactListKey, ArtifactList>> = _lists.asStateFlow()

    private val _byId = MutableStateFlow<Map<String, ArtifactItem>>(emptyMap())
    val byId: StateFlow<Map<String, ArtifactItem>> = _byId.asStateFlow()

    private val _refreshing = MutableStateFlow<Set<ArtifactListKey>>(emptySet())
    val refreshing: StateFlow<Set<ArtifactListKey>> = _refreshing.asStateFlow()

    private val fetchedAt = ConcurrentHashMap<ArtifactListKey, Long>()
    private val loads = ConcurrentHashMap<ArtifactListKey, Long>()
    private val loadSeq = AtomicLong()
    private val pages =
        object : LinkedHashMap<String, MutableStateFlow<ArtifactPage>>(PAGES_KEPT, LOAD_FACTOR, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, MutableStateFlow<ArtifactPage>>) =
                size > PAGES_KEPT
        }

    suspend fun load(
        key: ArtifactListKey,
        force: Boolean = false,
    ) {
        if (key.cached && _lists.value[key] == null) hydrate(key)
        val last = fetchedAt[key]
        if (!force && last != null && clockMs() - last < staleMs) return
        val seq = loadSeq.incrementAndGet()
        loads[key] = seq
        _refreshing.update { it + key }
        try {
            val listed = source.list(key.core, PagesParams(project = key.project, words = key.words?.ifBlank { null }))
            if (loads[key] != seq) return
            fetchedAt[key] = clockMs()
            settle(key, listed)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (loads[key] == seq) setList(key) { it.copy(hasLoaded = true, problem = problemOf(error)) }
        } finally {
            if (loads[key] == seq) _refreshing.update { it - key }
        }
    }

    fun refresh(key: ArtifactListKey) {
        scope.launch { load(key, force = true) }
    }

    fun page(
        core: String,
        id: String,
    ): StateFlow<ArtifactPage> = pageFlow(core, id).asStateFlow()

    suspend fun open(
        core: String,
        id: String,
    ) {
        val flow = pageFlow(core, id)
        val shown = shownOrCached(flow, core, id)
        if (shown == null) flow.value = ArtifactPage.Loading
        val doc =
            try {
                if (shown != null && stillLatest(core, id, shown)) return
                withTimeoutOrNull(readTimeoutMs) { source.read(core, id, readTimeoutMs) }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                if (shown == null) flow.value = ArtifactPage.Failed(problemOf(error))
                return
            }
        val html = doc?.html
        if (html == null) {
            val problem = if (doc == null) ArtifactWords.TIMED_OUT else ArtifactWords.COULD_NOT_LOAD
            if (shown == null) flow.value = ArtifactPage.Failed(problem)
            return
        }
        val lazyAssets = doc.lazyAssets == true
        val desk = doc.desk?.takeIf { it.isNotBlank() }
        val read = ArtifactPage.Ready(html, doc.page?.shownAt ?: 0L, lazyAssets, desk)
        if (read != shown) {
            flow.value = read
            kept.saveCached(
                htmlDiskKey(core, id),
                CachedHtml(html, read.shownAt, lazyAssets, desk),
                CachedHtml.serializer(),
                HTML_MAX_BYTES,
            )
        }
        doc.page?.let { record(ArtifactItem.of(core, it)) }
    }

    suspend fun versions(
        core: String,
        id: String,
    ): Result<PageVersions> = runCatchingHost { source.versions(core, id) }

    fun serveAsset(
        core: String,
        pageId: String,
        shownAt: Long,
        asset: String,
        rangeHeader: String?,
    ): WebResourceResponse =
        ArtifactAssetResponder.respond(
            host = core,
            pageId = pageId,
            shownAt = shownAt,
            asset = asset,
            rangeHeader = rangeHeader,
            source = source,
            cache = chunkCache,
        )

    /** An overwrite keeps the page's id and only moves `shownAt`, so only the host can say what is latest. */
    private suspend fun stillLatest(
        core: String,
        id: String,
        shown: ArtifactPage.Ready,
    ): Boolean {
        val latest = withTimeoutOrNull(readTimeoutMs) { source.latest(core, id) } ?: return false
        if (latest.shownAt != shown.shownAt) return false
        record(ArtifactItem.of(core, latest))
        return true
    }

    private suspend fun shownOrCached(
        flow: MutableStateFlow<ArtifactPage>,
        core: String,
        id: String,
    ): ArtifactPage.Ready? {
        (flow.value as? ArtifactPage.Ready)?.let { return it }
        val cached = kept.loadCached(htmlDiskKey(core, id), CachedHtml.serializer()) ?: return null
        return ArtifactPage.Ready(cached.html, cached.shownAt, cached.lazyAssets, cached.desk).also { flow.value = it }
    }

    fun pin(
        item: ArtifactItem,
        pinned: Boolean,
        done: (String?) -> Unit,
    ) = change(item, item.copy(pinned = pinned), done) {
        source.pin(item.core, item.id, pinned)
    }

    fun stopShare(
        item: ArtifactItem,
        done: (String?) -> Unit,
    ) = change(item, item.copy(shared = null), done) { source.stopShare(item.core, item.id) }

    fun share(
        item: ArtifactItem,
        done: (Result<PageShare>) -> Unit,
    ) {
        scope.launch {
            val shared =
                runCatchingHost {
                    source.share(
                        item.core,
                        SharePageParams(id = item.id, lifetimeMs = 0, anyone = true, told = true),
                    )
                }
            shared.onSuccess { record(item.copy(shared = it)) }
            done(shared)
        }
    }

    private fun change(
        before: ArtifactItem,
        after: ArtifactItem,
        done: (String?) -> Unit,
        send: suspend () -> Unit,
    ) {
        record(after)
        scope.launch {
            val sent = runCatchingHost { send() }
            sent.onFailure { record(before) }.onSuccess { refreshHost(before.core) }
            done(sent.exceptionOrNull()?.let(::problemOf))
        }
    }

    private suspend fun hydrate(key: ArtifactListKey) {
        val cached = kept.loadCached(key.diskKey, pagesSerializer) ?: return
        val items = cached.map { ArtifactItem.of(key.core, it) }
        _byId.update { map -> items.associateBy { it.key } + map }
        _lists.update {
                lists ->
            if (lists[key] != null) lists else lists + (key to ArtifactList(items, hasLoaded = true))
        }
    }

    private fun settle(
        key: ArtifactListKey,
        listed: List<ListedPage>,
    ) {
        val items = listed.map { ArtifactItem.of(key.core, it) }
        _byId.update { map -> map + items.associateBy { it.key } }
        if (_lists.value[key] == ArtifactList(items, hasLoaded = true)) return
        _lists.update { it + (key to ArtifactList(items, hasLoaded = true)) }
        if (key.cached) kept.saveCached(key.diskKey, listed, pagesSerializer)
    }

    private fun record(item: ArtifactItem) {
        _byId.update { it + (item.key to item) }
        _lists.update { lists ->
            lists.mapValues { (key, list) ->
                if (key.core != item.core || list.items.none { it.id == item.id && it != item }) {
                    list
                } else {
                    list.copy(items = list.items.map { if (it.id == item.id) item else it })
                }
            }
        }
    }

    private fun refreshHost(core: String) {
        _lists.value.keys.filter { it.core == core }.forEach(::refresh)
    }

    private fun setList(
        key: ArtifactListKey,
        change: (ArtifactList) -> ArtifactList,
    ) = _lists.update { it + (key to change(it[key] ?: ArtifactList())) }

    private fun pageFlow(
        core: String,
        id: String,
    ): MutableStateFlow<ArtifactPage> =
        synchronized(pages) { pages.getOrPut("$core/$id") { MutableStateFlow(ArtifactPage.Loading) } }

    private fun htmlDiskKey(
        core: String,
        id: String,
    ): String = "$core:artifacts:html:$id"

    private suspend fun <T> runCatchingHost(block: suspend () -> T): Result<T> =
        try {
            Result.success(block())
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            Result.failure(error)
        }

    private companion object {
        const val STALE_MS = 15_000L
        const val READ_TIMEOUT_MS = 25_000L
        const val HTML_MAX_BYTES = 1_536_000L
        const val PAGES_KEPT = 24
        const val LOAD_FACTOR = 0.75f
        val pagesSerializer = ListSerializer(ListedPage.serializer())
    }
}

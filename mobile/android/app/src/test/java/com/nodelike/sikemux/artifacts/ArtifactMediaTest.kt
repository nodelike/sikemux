package com.nodelike.sikemux.artifacts

import com.nodelike.sikemux.core.ListedPage
import com.nodelike.sikemux.core.PageAsset
import com.nodelike.sikemux.core.PageHtml
import com.nodelike.sikemux.core.PageShare
import com.nodelike.sikemux.core.PagesParams
import com.nodelike.sikemux.core.SharePageParams
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File
import java.util.Base64

class ArtifactMediaTest {
    @Test
    fun parsesAndResolvesStandardHttpRanges() {
        assertEquals(ByteRange.Bounded(0L, 1L), ArtifactRange.parse("bytes=0-1"))
        assertEquals(ByteRange.OpenEnded(1024L), ArtifactRange.parse("bytes=1024-"))
        assertEquals(ByteRange.Suffix(512L), ArtifactRange.parse("bytes=-512"))
        assertNull(ArtifactRange.parse("bytes=10-5"))
        assertNull(ArtifactRange.parse("items=0-1"))
        assertNull(ArtifactRange.parse("bytes=0-1, 2-3"))

        val probe = ArtifactRange.resolve("bytes=0-1", 10_000L)
        assertEquals(RangeOutcome.Partial(ResolvedRange(0L, 1L, 10_000L)), probe)
        assertEquals(206, ArtifactRange.statusCode(probe))
        assertEquals("Partial Content", ArtifactRange.reasonPhrase(probe))

        val probeHeaders = ArtifactRange.headers(probe, "video/mp4", "\"etag-1\"")
        assertEquals("bytes", probeHeaders["Accept-Ranges"])
        assertEquals("video/mp4", probeHeaders["Content-Type"])
        assertEquals("bytes 0-1/10000", probeHeaders["Content-Range"])
        assertEquals("2", probeHeaders["Content-Length"])
        assertEquals("\"etag-1\"", probeHeaders["ETag"])

        val open = ArtifactRange.resolve("bytes=5000-", 10_000L)
        assertEquals(RangeOutcome.Partial(ResolvedRange(5000L, 9999L, 10_000L)), open)
        assertEquals("5000", ArtifactRange.headers(open, "video/mp4")["Content-Length"])

        val clamped = ArtifactRange.resolve("bytes=9990-20000", 10_000L)
        assertEquals(RangeOutcome.Partial(ResolvedRange(9990L, 9999L, 10_000L)), clamped)

        val suffix = ArtifactRange.resolve("bytes=-250", 10_000L)
        assertEquals(RangeOutcome.Partial(ResolvedRange(9750L, 9999L, 10_000L)), suffix)

        val full = ArtifactRange.resolve(null, 10_000L)
        assertEquals(RangeOutcome.Full(10_000L), full)
        assertEquals(200, ArtifactRange.statusCode(full))
        val fullHeaders = ArtifactRange.headers(full, "image/png")
        assertEquals("bytes", fullHeaders["Accept-Ranges"])
        assertEquals("10000", fullHeaders["Content-Length"])
        assertNull(fullHeaders["Content-Range"])

        val outOfBounds = ArtifactRange.resolve("bytes=10000-", 10_000L)
        assertEquals(RangeOutcome.Unsatisfiable(10_000L), outOfBounds)
        assertEquals(416, ArtifactRange.statusCode(outOfBounds))
        val unsatHeaders = ArtifactRange.headers(outOfBounds, "video/mp4")
        assertEquals("bytes */10000", unsatHeaders["Content-Range"])
        assertEquals("0", unsatHeaders["Content-Length"])
    }

    @Test
    fun evictsLeastRecentlyUsedChunksWhenOverBudget(
        @TempDir tempDir: File,
    ) {
        var now = 1_000L
        val cache = ArtifactChunkCache(directory = tempDir, maxBytes = 100L, clockMs = { now })
        val k0 = ArtifactChunkKey("core-a", "page-1", "0-clip.mp4", "\"v1\"", 0L)
        val k1 = ArtifactChunkKey("core-a", "page-1", "0-clip.mp4", "\"v1\"", 1L)
        val k2 = ArtifactChunkKey("core-a", "page-1", "0-clip.mp4", "\"v1\"", 2L)

        cache.put(k0, ByteArray(40) { 1 })
        now += 10
        cache.put(k1, ByteArray(40) { 2 })
        now += 10
        // Touch k0 so k1 becomes the least recently used entry.
        assertNotNull(cache.get(k0))
        now += 10
        cache.put(k2, ByteArray(40) { 3 })

        assertEquals(80L, cache.currentBytes())
        assertNotNull(cache.get(k0))
        assertNull(cache.get(k1))
        assertNotNull(cache.get(k2))

        // Reloading from the same directory preserves existing cached chunks and total size.
        val reloaded = ArtifactChunkCache(directory = tempDir, maxBytes = 100L, clockMs = { now })
        assertEquals(80L, reloaded.currentBytes())
        assertArrayEquals(ByteArray(40) { 1 }, reloaded.get(k0))
        assertArrayEquals(ByteArray(40) { 3 }, reloaded.get(k2))
    }

    @Test
    fun streamsAcrossChunksAndReusesDiskCache(
        @TempDir tempDir: File,
    ) {
        val payload = ByteArray(100) { idx -> (idx * 3).toByte() }
        val source = FakeAssets(payload)
        val cache = ArtifactChunkCache(directory = tempDir, maxBytes = 1024L)
        val firstRead =
            ArtifactAssetStream(
                host = "core-a",
                pageId = "page-1",
                shownAt = 1L,
                asset = "0-clip.mp4",
                startOffset = 10L,
                endInclusive = 79L,
                etag = "\"e1\"",
                source = source,
                cache = cache,
                chunkSize = 32L,
            ).use { it.readBytes() }

        assertArrayEquals(payload.copyOfRange(10, 80), firstRead)
        assertEquals(3, source.fetches)

        // Re-reading a subrange inside the same chunks hits disk cache with zero RPC calls.
        val cachedRead =
            ArtifactAssetStream(
                host = "core-a",
                pageId = "page-1",
                shownAt = 1L,
                asset = "0-clip.mp4",
                startOffset = 20L,
                endInclusive = 60L,
                etag = "\"e1\"",
                source = source,
                cache = cache,
                chunkSize = 32L,
            ).use { it.readBytes() }

        assertArrayEquals(payload.copyOfRange(20, 61), cachedRead)
        assertEquals(3, source.fetches)
    }

    @Test
    fun `an overwritten artifact asks again for an image that kept its name`(
        @TempDir tempDir: File,
    ) {
        val cache = ArtifactChunkCache(directory = tempDir, maxBytes = 1024L)
        val source = FakeAssets(byteArrayOf(1, 1), etag = "\"v1\"")

        fun etagAt(shownAt: Long) =
            ArtifactAssetResponder.resolveMeta(
                host = "core-a",
                pageId = "page-1",
                shownAt = shownAt,
                asset = "0-shot.png",
                source = source,
                cache = cache,
                chunkSize = 32L,
                timeoutMs = 1_000L,
            )?.etag

        assertEquals("\"v1\"", etagAt(100L))
        source.payload = byteArrayOf(2, 2)
        source.etag = "\"v2\""
        assertEquals("\"v2\"", etagAt(200L))
        assertEquals("\"v2\"", etagAt(200L))
        assertEquals(2, source.fetches)
        assertEquals("no-cache", ArtifactRange.headers(RangeOutcome.Full(2L), "image/png")["Cache-Control"])
    }

    private class FakeAssets(
        var payload: ByteArray,
        var etag: String = "\"e1\"",
    ) : ArtifactSource {
        var fetches = 0

        override suspend fun list(
            core: String,
            params: PagesParams,
        ): List<ListedPage> = emptyList()

        override suspend fun read(
            core: String,
            id: String,
            timeoutMs: Long,
        ): PageHtml = PageHtml(html = "")

        override suspend fun latest(
            core: String,
            id: String,
        ): ListedPage? = null

        override suspend fun readAsset(
            core: String,
            id: String,
            asset: String,
            offset: Long,
            length: Long,
            timeoutMs: Long,
        ): PageAsset {
            fetches++
            val start = offset.toInt().coerceAtMost(payload.size)
            val end = (offset + length).toInt().coerceAtMost(payload.size)
            return PageAsset(
                bytesB64 = Base64.getEncoder().encodeToString(payload.copyOfRange(start, end)),
                contentType = "video/mp4",
                offset = offset,
                totalSize = payload.size.toLong(),
                etag = etag,
            )
        }

        override suspend fun pin(
            core: String,
            id: String,
            pinned: Boolean,
        ) = Unit

        override suspend fun share(
            core: String,
            params: SharePageParams,
        ): PageShare = throw UnsupportedOperationException()

        override suspend fun stopShare(
            core: String,
            id: String,
        ) = Unit
    }
}

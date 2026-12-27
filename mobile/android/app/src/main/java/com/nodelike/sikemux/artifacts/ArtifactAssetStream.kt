package com.nodelike.sikemux.artifacts

import android.webkit.WebResourceResponse
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.runBlocking
import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InputStream
import java.util.Base64
import java.util.concurrent.atomic.AtomicBoolean

const val ARTIFACT_CHUNK_SIZE: Long = 512L * 1024L
private const val ASSET_CHUNK_TIMEOUT_MS: Long = 30_000L

class ArtifactAssetStream(
    private val host: String,
    private val pageId: String,
    private val shownAt: Long,
    private val asset: String,
    private val startOffset: Long,
    private val endInclusive: Long,
    private val etag: String,
    private val source: ArtifactSource,
    private val cache: ArtifactChunkCache?,
    private val chunkSize: Long = ARTIFACT_CHUNK_SIZE,
    private val timeoutMs: Long = ASSET_CHUNK_TIMEOUT_MS,
) : InputStream() {
    private var cursor = startOffset
    private var activeChunkIndex = -1L
    private var activeChunk: ByteArray = ByteArray(0)
    private val closed = AtomicBoolean(false)

    override fun read(): Int {
        val single = ByteArray(1)
        val n = read(single, 0, 1)
        return if (n <= 0) -1 else single[0].toInt() and BYTE_MASK
    }

    override fun read(
        buffer: ByteArray,
        offset: Int,
        length: Int,
    ): Int {
        if (closed.get() || cursor > endInclusive) return -1
        if (length == 0) return 0
        val chunkIndex = cursor / chunkSize
        val chunk = loadChunk(chunkIndex)
        val withinChunk = (cursor - chunkIndex * chunkSize).toInt()
        if (withinChunk >= chunk.size) return -1
        val remainingInRange = (endInclusive - cursor + 1L).coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
        val availableInChunk = chunk.size - withinChunk
        val toCopy = minOf(length, remainingInRange, availableInChunk)
        System.arraycopy(chunk, withinChunk, buffer, offset, toCopy)
        cursor += toCopy.toLong()
        return toCopy
    }

    override fun close() {
        closed.set(true)
        activeChunk = ByteArray(0)
    }

    private fun loadChunk(chunkIndex: Long): ByteArray {
        if (chunkIndex == activeChunkIndex) return activeChunk
        if (closed.get()) return ByteArray(0)
        val key = ArtifactChunkKey(host, pageId, asset, etag, chunkIndex)
        cache?.get(key)?.let { cached ->
            activeChunkIndex = chunkIndex
            activeChunk = cached
            return cached
        }
        val chunkOffset = chunkIndex * chunkSize
        val fetched =
            try {
                runBlocking { source.readAsset(host, pageId, asset, chunkOffset, chunkSize, timeoutMs) }
            } catch (cancelled: CancellationException) {
                throw IOException("Asset stream cancelled", cancelled)
            } catch (error: Exception) {
                throw IOException("Failed to fetch artifact asset chunk", error)
            }
        val decoded = decodeBase64(fetched.bytesB64)
        if (fetched.etag == etag) {
            cache?.put(key, decoded)
        } else {
            val meta = ArtifactAssetMeta(fetched.totalSize, fetched.contentType, fetched.etag)
            cache?.putMeta(host, pageId, shownAt, asset, meta)
            cache?.put(key.copy(etag = fetched.etag), decoded)
        }
        activeChunkIndex = chunkIndex
        activeChunk = decoded
        return decoded
    }

    private companion object {
        const val BYTE_MASK = 0xFF
    }
}

object ArtifactAssetResponder {
    fun respond(
        host: String,
        pageId: String,
        shownAt: Long,
        asset: String,
        rangeHeader: String?,
        source: ArtifactSource,
        cache: ArtifactChunkCache?,
        chunkSize: Long = ARTIFACT_CHUNK_SIZE,
        timeoutMs: Long = ASSET_CHUNK_TIMEOUT_MS,
    ): WebResourceResponse {
        val meta =
            resolveMeta(host, pageId, shownAt, asset, source, cache, chunkSize, timeoutMs)
                ?: return emptyResponse(STATUS_NOT_FOUND, "Not Found")
        val outcome = ArtifactRange.resolve(rangeHeader, meta.totalSize)
        val headers = ArtifactRange.headers(outcome, meta.contentType, meta.etag)
        val mime = ArtifactRange.mimeOnly(meta.contentType)
        val charset = ArtifactRange.charsetOf(meta.contentType)
        val body: InputStream =
            when (outcome) {
                is RangeOutcome.Unsatisfiable -> ByteArrayInputStream(ByteArray(0))
                is RangeOutcome.Full ->
                    if (outcome.totalSize == 0L) {
                        ByteArrayInputStream(ByteArray(0))
                    } else {
                        ArtifactAssetStream(
                            host = host,
                            pageId = pageId,
                            shownAt = shownAt,
                            asset = asset,
                            startOffset = 0L,
                            endInclusive = outcome.totalSize - 1L,
                            etag = meta.etag,
                            source = source,
                            cache = cache,
                            chunkSize = chunkSize,
                            timeoutMs = timeoutMs,
                        )
                    }
                is RangeOutcome.Partial ->
                    ArtifactAssetStream(
                        host = host,
                        pageId = pageId,
                        shownAt = shownAt,
                        asset = asset,
                        startOffset = outcome.range.start,
                        endInclusive = outcome.range.endInclusive,
                        etag = meta.etag,
                        source = source,
                        cache = cache,
                        chunkSize = chunkSize,
                        timeoutMs = timeoutMs,
                    )
            }
        return WebResourceResponse(
            mime,
            charset,
            ArtifactRange.statusCode(outcome),
            ArtifactRange.reasonPhrase(outcome),
            headers,
            body,
        )
    }

    fun emptyResponse(
        statusCode: Int,
        reasonPhrase: String,
    ): WebResourceResponse =
        WebResourceResponse(
            "text/plain",
            "utf-8",
            statusCode,
            reasonPhrase,
            mapOf("Content-Length" to "0"),
            ByteArrayInputStream(ByteArray(0)),
        )

    internal fun resolveMeta(
        host: String,
        pageId: String,
        shownAt: Long,
        asset: String,
        source: ArtifactSource,
        cache: ArtifactChunkCache?,
        chunkSize: Long,
        timeoutMs: Long,
    ): ArtifactAssetMeta? {
        cache?.meta(host, pageId, shownAt, asset)?.let { return it }
        val first =
            try {
                runBlocking { source.readAsset(host, pageId, asset, 0L, chunkSize, timeoutMs) }
            } catch (_: Exception) {
                return null
            }
        val meta = ArtifactAssetMeta(first.totalSize, first.contentType, first.etag)
        cache?.putMeta(host, pageId, shownAt, asset, meta)
        val decoded = decodeBase64(first.bytesB64)
        if (decoded.isNotEmpty()) {
            cache?.put(ArtifactChunkKey(host, pageId, asset, first.etag, 0L), decoded)
        }
        return meta
    }

    private const val STATUS_NOT_FOUND = 404
}

private fun decodeBase64(encoded: String): ByteArray =
    if (encoded.isEmpty()) ByteArray(0) else Base64.getDecoder().decode(encoded)

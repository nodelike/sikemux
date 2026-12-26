package com.nodelike.sikemux.artifacts

import java.io.File
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap

data class ArtifactAssetMeta(
    val totalSize: Long,
    val contentType: String,
    val etag: String,
)

data class ArtifactChunkKey(
    val host: String,
    val pageId: String,
    val asset: String,
    val etag: String,
    val chunkIndex: Long,
)

class ArtifactChunkCache(
    private val directory: File,
    private val maxBytes: Long = DEFAULT_MAX_BYTES,
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    private val lock = Any()
    private val entries = LinkedHashMap<String, Long>(INITIAL_CAPACITY, LOAD_FACTOR, true)
    private val metas = ConcurrentHashMap<String, ArtifactAssetMeta>()
    private var totalBytes = 0L
    private var initialized = false

    /** [shownAt] is the revision of the page asking: an overwrite can reuse an asset's name. */
    fun meta(
        host: String,
        pageId: String,
        shownAt: Long,
        asset: String,
    ): ArtifactAssetMeta? = metas[metaKey(host, pageId, shownAt, asset)]

    fun putMeta(
        host: String,
        pageId: String,
        shownAt: Long,
        asset: String,
        meta: ArtifactAssetMeta,
    ) {
        metas[metaKey(host, pageId, shownAt, asset)] = meta
    }

    fun get(key: ArtifactChunkKey): ByteArray? =
        synchronized(lock) {
            ensureInitialized()
            val name = fileName(key)
            if (entries[name] == null) return null
            val file = File(directory, name)
            if (!file.isFile) {
                entries.remove(name)?.let { removed -> totalBytes = (totalBytes - removed).coerceAtLeast(0L) }
                return null
            }
            val bytes =
                try {
                    file.readBytes()
                } catch (_: IOException) {
                    return null
                }
            file.setLastModified(clockMs())
            bytes
        }

    fun put(
        key: ArtifactChunkKey,
        bytes: ByteArray,
    ) {
        if (bytes.size.toLong() > maxBytes) return
        synchronized(lock) {
            ensureInitialized()
            if (!directory.exists()) directory.mkdirs()
            val name = fileName(key)
            val target = File(directory, name)
            val temp = File(directory, "$name.${System.nanoTime()}.tmp")
            try {
                temp.writeBytes(bytes)
                if (!temp.renameTo(target)) {
                    target.writeBytes(bytes)
                    temp.delete()
                }
                target.setLastModified(clockMs())
            } catch (_: IOException) {
                temp.delete()
                return
            }
            val size = bytes.size.toLong()
            val previous = entries.put(name, size) ?: 0L
            totalBytes = (totalBytes - previous + size).coerceAtLeast(0L)
            evictIfNeeded(protect = name)
        }
    }

    fun currentBytes(): Long =
        synchronized(lock) {
            ensureInitialized()
            totalBytes
        }

    private fun ensureInitialized() {
        if (initialized) return
        initialized = true
        if (!directory.isDirectory) return
        val existing =
            directory.listFiles()
                ?.filter { it.isFile && it.name.endsWith(CHUNK_SUFFIX) }
                ?.sortedBy { it.lastModified() }
                .orEmpty()
        for (file in existing) {
            val len = file.length()
            entries[file.name] = len
            totalBytes += len
        }
        evictIfNeeded(protect = null)
    }

    private fun evictIfNeeded(protect: String?) {
        if (totalBytes <= maxBytes) return
        val iterator = entries.entries.iterator()
        while (totalBytes > maxBytes && iterator.hasNext()) {
            val eldest = iterator.next()
            if (eldest.key == protect) continue
            File(directory, eldest.key).delete()
            totalBytes = (totalBytes - eldest.value).coerceAtLeast(0L)
            iterator.remove()
        }
    }

    private fun metaKey(
        host: String,
        pageId: String,
        shownAt: Long,
        asset: String,
    ): String = "$host\u0000$pageId\u0000$shownAt\u0000$asset"

    private fun fileName(key: ArtifactChunkKey): String {
        val digest = MessageDigest.getInstance("SHA-256")
        val raw = "${key.host}\u0000${key.pageId}\u0000${key.asset}\u0000${key.etag}\u0000${key.chunkIndex}"
        val bytes = digest.digest(raw.toByteArray(Charsets.UTF_8))
        val hex = StringBuilder(bytes.size * 2)
        for (byte in bytes) {
            val value = byte.toInt() and BYTE_MASK
            hex.append(HEX_CHARS[value ushr NIBBLE_SHIFT])
            hex.append(HEX_CHARS[value and NIBBLE_MASK])
        }
        hex.append(CHUNK_SUFFIX)
        return hex.toString()
    }

    companion object {
        const val DEFAULT_MAX_BYTES: Long = 256L * 1024L * 1024L
        private const val INITIAL_CAPACITY = 64
        private const val LOAD_FACTOR = 0.75f
        private const val CHUNK_SUFFIX = ".chunk"
        private const val BYTE_MASK = 0xFF
        private const val NIBBLE_SHIFT = 4
        private const val NIBBLE_MASK = 0x0F
        private val HEX_CHARS = "0123456789abcdef".toCharArray()
    }
}

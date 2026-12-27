package com.nodelike.sikemux.voice

import androidx.compose.runtime.Immutable

internal const val VOICE_SAMPLE_RATE_HZ = 16_000
internal const val VOICE_BYTES_PER_SAMPLE = 2
internal const val VOICE_BYTES_PER_SECOND = VOICE_SAMPLE_RATE_HZ * VOICE_BYTES_PER_SAMPLE
internal const val MAX_PREBUFFER_SECONDS = 120
internal const val MAX_PREBUFFER_BYTES = VOICE_BYTES_PER_SECOND * MAX_PREBUFFER_SECONDS

@Immutable
data class RingBufferStats(
    val bufferedBytes: Int = 0,
    val chunkCount: Int = 0,
    val durationMs: Int = 0,
    val truncated: Boolean = false,
)

/**
 * Bounded FIFO ring buffer for 16 kHz mono PCM16LE chunks captured before the host
 * dictation session is ready (or retained for retry if the host is unreachable on Stop).
 */
internal class VoicePcmRingBuffer(
    private val maxBytes: Int = MAX_PREBUFFER_BYTES,
) {
    init {
        require(maxBytes >= VOICE_BYTES_PER_SAMPLE && maxBytes % VOICE_BYTES_PER_SAMPLE == 0) {
            "maxBytes must be a positive even PCM16LE byte count"
        }
    }

    private val lock = Any()
    private val chunks = ArrayDeque<VoiceAudioChunk>()
    private var totalBytes = 0
    private var truncated = false

    fun append(chunk: VoiceAudioChunk): RingBufferStats =
        synchronized(lock) {
            if (chunk.pcm16.isEmpty()) return@synchronized snapshotStatsLocked()
            val normalized = trimOversizedChunk(chunk)
            if (normalized.pcm16.size < chunk.pcm16.size) {
                truncated = true
            }
            while (totalBytes + normalized.pcm16.size > maxBytes && chunks.isNotEmpty()) {
                val dropped = chunks.removeFirst()
                totalBytes -= dropped.pcm16.size
                truncated = true
            }
            chunks.addLast(normalized)
            totalBytes += normalized.pcm16.size
            snapshotStatsLocked()
        }

    fun drain(): List<VoiceAudioChunk> =
        synchronized(lock) {
            if (chunks.isEmpty()) return@synchronized emptyList()
            val drained = chunks.toList()
            chunks.clear()
            totalBytes = 0
            truncated = false
            drained
        }

    fun snapshot(): List<VoiceAudioChunk> = synchronized(lock) { chunks.toList() }

    fun stats(): RingBufferStats = synchronized(lock) { snapshotStatsLocked() }

    fun isEmpty(): Boolean = synchronized(lock) { chunks.isEmpty() }

    fun clear() {
        synchronized(lock) {
            chunks.clear()
            totalBytes = 0
            truncated = false
        }
    }

    private fun trimOversizedChunk(chunk: VoiceAudioChunk): VoiceAudioChunk {
        if (chunk.pcm16.size <= maxBytes) return chunk
        val keep = maxBytes - (maxBytes % VOICE_BYTES_PER_SAMPLE)
        val start = (chunk.pcm16.size - keep).let { it - (it % VOICE_BYTES_PER_SAMPLE) }
        return chunk.copy(pcm16 = chunk.pcm16.copyOfRange(start, chunk.pcm16.size))
    }

    private fun snapshotStatsLocked(): RingBufferStats =
        RingBufferStats(
            bufferedBytes = totalBytes,
            chunkCount = chunks.size,
            durationMs = pcmBytesToDurationMs(totalBytes),
            truncated = truncated,
        )
}

internal fun pcmBytesToDurationMs(bytes: Int): Int {
    if (bytes <= 0) return 0
    return ((bytes.toLong() * 1_000L) / VOICE_BYTES_PER_SECOND).toInt()
}

/**
 * Coordinates instant local PCM16LE buffering before the host session opens, an atomic
 * ordered flush once `VoiceDictationUploader` attaches, and a bounded session copy for retry.
 */
internal class BufferedDictationAudio(
    maxBytes: Int = MAX_PREBUFFER_BYTES,
) {
    private val lock = Any()
    private val pendingUpload = VoicePcmRingBuffer(maxBytes)
    private val retained = VoicePcmRingBuffer(maxBytes)
    private var uploader: VoiceDictationUploader? = null

    fun onChunk(chunk: VoiceAudioChunk): RingBufferStats =
        synchronized(lock) {
            val stats = retained.append(chunk)
            val liveUploader = uploader
            if (liveUploader != null) {
                liveUploader.enqueue(chunk)
            } else {
                pendingUpload.append(chunk)
            }
            stats
        }

    fun attachUploader(next: VoiceDictationUploader): Int =
        synchronized(lock) {
            uploader = next
            val buffered = pendingUpload.drain()
            buffered.forEach(next::enqueue)
            buffered.size
        }

    /** Lets go of the uploader and lines up everything heard so far for the next one. */
    fun rewind() =
        synchronized(lock) {
            uploader = null
            pendingUpload.clear()
            retained.snapshot().forEach(pendingUpload::append)
        }

    fun retainedSnapshot(): List<VoiceAudioChunk> = synchronized(lock) { retained.snapshot() }

    fun retainedStats(): RingBufferStats = synchronized(lock) { retained.stats() }

    fun clear() {
        synchronized(lock) {
            uploader = null
            pendingUpload.clear()
            retained.clear()
        }
    }
}

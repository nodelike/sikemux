package com.nodelike.sikemux.voice

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlin.math.sqrt

private const val HASH_MULTIPLIER = 31

internal data class VoiceAudioChunk(
    val pcm16: ByteArray,
    val rms: Float,
    val sequence: Long,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is VoiceAudioChunk) return false
        return sequence == other.sequence && rms == other.rms && pcm16.contentEquals(other.pcm16)
    }

    override fun hashCode(): Int {
        var result = pcm16.contentHashCode()
        result = HASH_MULTIPLIER * result + rms.hashCode()
        result = HASH_MULTIPLIER * result + sequence.hashCode()
        return result
    }
}

/**
 * Captures 16 kHz mono PCM16LE audio on [ioDispatcher] via [AudioRecord].
 * Zero background work or timers when idle; releases hardware immediately on [stop].
 */
internal class VoiceAudioCapture(
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    private var job: Job? = null

    @Volatile
    private var activeRecord: AudioRecord? = null

    @SuppressLint("MissingPermission")
    fun start(
        onChunk: (VoiceAudioChunk) -> Unit,
        onError: (String) -> Unit,
    ): Boolean {
        stop()
        val minBuf = AudioRecord.getMinBufferSize(SAMPLE_RATE_HZ, CHANNEL_CONFIG, AUDIO_ENCODING)
        if (minBuf <= 0) {
            onError("Microphone capture is unavailable on this device.")
            return false
        }
        val chunkBytes = CHUNK_SAMPLES * BYTES_PER_SAMPLE
        val bufferSize = maxOf(minBuf * BUFFER_MULTIPLIER, chunkBytes * BUFFER_MULTIPLIER)
        val record =
            runCatching {
                AudioRecord(
                    MediaRecorder.AudioSource.VOICE_COMMUNICATION,
                    SAMPLE_RATE_HZ,
                    CHANNEL_CONFIG,
                    AUDIO_ENCODING,
                    bufferSize,
                )
            }.getOrNull()
        if (record == null || record.state != AudioRecord.STATE_INITIALIZED) {
            runCatching { record?.release() }
            onError("Could not open the microphone.")
            return false
        }

        activeRecord = record
        job =
            scope.launch(ioDispatcher) {
                readLoop(record, chunkBytes, onChunk, onError)
            }
        return true
    }

    fun stop() {
        job?.cancel()
        job = null
        val record = activeRecord
        activeRecord = null
        if (record != null) {
            runCatching { record.stop() }
            runCatching { record.release() }
        }
    }

    private fun readLoop(
        record: AudioRecord,
        chunkBytes: Int,
        onChunk: (VoiceAudioChunk) -> Unit,
        onError: (String) -> Unit,
    ) {
        val pcmBuffer = ByteArray(chunkBytes)
        var seq = 0L
        try {
            record.startRecording()
            while (job?.isActive == true && activeRecord === record) {
                val read = record.read(pcmBuffer, 0, pcmBuffer.size)
                if (read > 0) {
                    val copy = pcmBuffer.copyOf(read)
                    seq += 1L
                    onChunk(VoiceAudioChunk(copy, computeRms(copy), seq))
                } else if (read < 0) {
                    onError("Microphone stream ended unexpectedly.")
                    break
                }
            }
        } catch (_: SecurityException) {
            onError("Microphone permission is required for voice.")
        } catch (_: IllegalStateException) {
            onError("Audio capture was interrupted.")
        } finally {
            runCatching { record.stop() }
            runCatching { record.release() }
            if (activeRecord === record) activeRecord = null
        }
    }

    private companion object {
        const val SAMPLE_RATE_HZ = 16_000
        const val CHUNK_SAMPLES = 3_200 // 200 ms at 16 kHz
        const val BYTES_PER_SAMPLE = 2
        const val BUFFER_MULTIPLIER = 2
        const val CHANNEL_CONFIG = AudioFormat.CHANNEL_IN_MONO
        const val AUDIO_ENCODING = AudioFormat.ENCODING_PCM_16BIT
        const val MAX_PCM_AMPLITUDE = 32_768f
        const val RMS_GAIN = 4.8f

        fun computeRms(bytes: ByteArray): Float {
            val samples = bytes.size / BYTES_PER_SAMPLE
            if (samples <= 0) return 0f
            var sumSq = 0.0
            var idx = 0
            while (idx + 1 < bytes.size) {
                val lo = bytes[idx].toInt() and 0xFF
                val hi = bytes[idx + 1].toInt() shl 8
                val sample = (hi or lo).toShort().toFloat() / MAX_PCM_AMPLITUDE
                sumSq += (sample * sample).toDouble()
                idx += BYTES_PER_SAMPLE
            }
            val rms = sqrt(sumSq / samples).toFloat()
            return (rms * RMS_GAIN).coerceIn(0f, 1f)
        }
    }
}

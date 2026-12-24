package com.nodelike.sikemux.voice

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.io.ByteArrayOutputStream
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.log10
import kotlin.math.sqrt

private const val HASH_MULTIPLIER = 31
private const val BYTES_PER_SAMPLE = 2
private const val MAX_PCM_AMPLITUDE = 32_768.0
private const val MIN_RMS_FLOOR = 1e-6
private const val DB_SCALE = 20.0
private const val MIN_VOICE_DB = -52.0
private const val MAX_VOICE_DB = -8.0

internal data class VoiceAudioChunk(
    val pcm16: ByteArray,
    val rms: Float,
    val sequence: Long,
    val isFinal: Boolean = false,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is VoiceAudioChunk) return false
        return sequence == other.sequence &&
            rms == other.rms &&
            isFinal == other.isFinal &&
            pcm16.contentEquals(other.pcm16)
    }

    override fun hashCode(): Int {
        var result = pcm16.contentHashCode()
        result = HASH_MULTIPLIER * result + rms.hashCode()
        result = HASH_MULTIPLIER * result + sequence.hashCode()
        result = HASH_MULTIPLIER * result + isFinal.hashCode()
        return result
    }
}

internal interface VoiceCaptureHandle {
    fun start(
        preferVoiceRecognition: Boolean = true,
        onLevel: (Float) -> Unit = {},
        onChunk: (VoiceAudioChunk) -> Unit,
        onError: (String) -> Unit,
    ): Boolean

    fun stop(flushPending: Boolean = true): Job?
}

/**
 * Maps 16-bit little-endian PCM frames onto a perceptual dBFS meter in `0f..1f`.
 * Normal conversational speech (-40..-16 dBFS) animates comfortably above the waveform floor.
 */
internal fun computeVoiceLevel(pcm16: ByteArray): Float {
    val samples = pcm16.size / BYTES_PER_SAMPLE
    if (samples <= 0) return 0f
    var sumSq = 0.0
    var idx = 0
    while (idx + 1 < pcm16.size) {
        val lo = pcm16[idx].toInt() and BYTE_MASK
        val hi = pcm16[idx + 1].toInt() shl BYTE_SHIFT
        val normalized = (hi or lo).toShort().toDouble() / MAX_PCM_AMPLITUDE
        sumSq += normalized * normalized
        idx += BYTES_PER_SAMPLE
    }
    val rms = sqrt(sumSq / samples)
    if (rms <= MIN_RMS_FLOOR) return 0f
    val db = DB_SCALE * log10(rms)
    return ((db - MIN_VOICE_DB) / (MAX_VOICE_DB - MIN_VOICE_DB)).toFloat().coerceIn(0f, 1f)
}

private const val BYTE_MASK = 0xFF
private const val BYTE_SHIFT = 8

/**
 * Captures 16 kHz mono PCM16LE audio on [ioDispatcher] via [AudioRecord].
 * Zero background work or timers when idle; flushes trailing audio on stop and releases hardware.
 */
internal class VoiceAudioCapture(
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) : VoiceCaptureHandle {
    private val running = AtomicBoolean(false)
    private val flushOnStop = AtomicBoolean(false)
    private var job: Job? = null

    @Volatile
    private var activeRecord: AudioRecord? = null

    @SuppressLint("MissingPermission")
    override fun start(
        preferVoiceRecognition: Boolean,
        onLevel: (Float) -> Unit,
        onChunk: (VoiceAudioChunk) -> Unit,
        onError: (String) -> Unit,
    ): Boolean {
        stop(flushPending = false)
        val minBuf = AudioRecord.getMinBufferSize(SAMPLE_RATE_HZ, CHANNEL_CONFIG, AUDIO_ENCODING)
        if (minBuf <= 0) {
            onError("Microphone capture is unavailable on this device.")
            return false
        }
        val chunkBytes = CHUNK_SAMPLES * BYTES_PER_SAMPLE
        val bufferSize = maxOf(minBuf * BUFFER_MULTIPLIER, chunkBytes * BUFFER_MULTIPLIER)
        val record = openAudioRecord(preferVoiceRecognition, bufferSize)
        if (record == null) {
            onError("Could not open the microphone.")
            return false
        }

        activeRecord = record
        flushOnStop.set(false)
        running.set(true)
        job =
            scope.launch(ioDispatcher) {
                readLoop(record, chunkBytes, onLevel, onChunk, onError)
            }
        return true
    }

    override fun stop(flushPending: Boolean): Job? {
        flushOnStop.set(flushPending)
        running.set(false)
        val currentJob = job
        job = null
        val record = activeRecord
        if (record != null) {
            runCatching { record.stop() }
        }
        if (!flushPending) {
            currentJob?.cancel()
            activeRecord = null
            if (record != null) {
                runCatching { record.release() }
            }
            return null
        }
        return currentJob
    }

    @SuppressLint("MissingPermission")
    private fun openAudioRecord(
        preferVoiceRecognition: Boolean,
        bufferSize: Int,
    ): AudioRecord? {
        val sources =
            if (preferVoiceRecognition) {
                intArrayOf(
                    MediaRecorder.AudioSource.VOICE_RECOGNITION,
                    MediaRecorder.AudioSource.MIC,
                    MediaRecorder.AudioSource.VOICE_COMMUNICATION,
                )
            } else {
                intArrayOf(
                    MediaRecorder.AudioSource.VOICE_COMMUNICATION,
                    MediaRecorder.AudioSource.VOICE_RECOGNITION,
                    MediaRecorder.AudioSource.MIC,
                )
            }
        for (source in sources) {
            val candidate =
                runCatching {
                    AudioRecord(source, SAMPLE_RATE_HZ, CHANNEL_CONFIG, AUDIO_ENCODING, bufferSize)
                }.getOrNull()
            if (candidate != null && candidate.state == AudioRecord.STATE_INITIALIZED) {
                return candidate
            }
            runCatching { candidate?.release() }
        }
        return null
    }

    private suspend fun readLoop(
        record: AudioRecord,
        chunkBytes: Int,
        onLevel: (Float) -> Unit,
        onChunk: (VoiceAudioChunk) -> Unit,
        onError: (String) -> Unit,
    ) {
        val pending = ByteArrayOutputStream(chunkBytes)
        var seq = 0L
        var lastLevel = 0f
        try {
            record.startRecording()
            if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
                onError("Microphone is busy or unavailable.")
                return
            }
            val result = drainAudioFrames(record, chunkBytes, pending, onLevel, onChunk, onError)
            seq = result.first
            lastLevel = result.second
        } catch (_: SecurityException) {
            onError("Microphone permission is required for voice.")
        } catch (_: IllegalStateException) {
            onError("Audio capture was interrupted.")
        } finally {
            if (flushOnStop.get() && pending.size() > 0) {
                emitPendingChunk(pending, seq, isFinal = true, minLevel = lastLevel, onChunk = onChunk)
            }
            runCatching { record.stop() }
            runCatching { record.release() }
            if (activeRecord === record) activeRecord = null
        }
    }

    private suspend fun drainAudioFrames(
        record: AudioRecord,
        chunkBytes: Int,
        pending: ByteArrayOutputStream,
        onLevel: (Float) -> Unit,
        onChunk: (VoiceAudioChunk) -> Unit,
        onError: (String) -> Unit,
    ): Pair<Long, Float> {
        val frameBuffer = ByteArray(FRAME_SAMPLES * BYTES_PER_SAMPLE)
        var seq = 0L
        var lastLevel = 0f
        var streamOk = true
        while (streamOk && isCapturing(record)) {
            val read = record.read(frameBuffer, 0, frameBuffer.size)
            when {
                read > 0 -> {
                    val frame = frameBuffer.copyOf(read)
                    lastLevel = computeVoiceLevel(frame)
                    onLevel(lastLevel)
                    pending.write(frame)
                    if (pending.size() >= chunkBytes) {
                        seq = emitPendingChunk(pending, seq, isFinal = false, minLevel = 0f, onChunk = onChunk)
                    }
                }
                read < 0 && running.get() -> {
                    onError("Microphone stream ended unexpectedly.")
                    streamOk = false
                }
            }
        }
        return seq to lastLevel
    }

    private suspend fun isCapturing(record: AudioRecord): Boolean =
        currentCoroutineContext().isActive && running.get() && activeRecord === record

    private fun emitPendingChunk(
        pending: ByteArrayOutputStream,
        previousSeq: Long,
        isFinal: Boolean,
        minLevel: Float,
        onChunk: (VoiceAudioChunk) -> Unit,
    ): Long {
        val bytes = pending.toByteArray()
        pending.reset()
        val nextSeq = previousSeq + 1L
        val level = computeVoiceLevel(bytes).coerceAtLeast(minLevel)
        onChunk(VoiceAudioChunk(bytes, level, nextSeq, isFinal = isFinal))
        return nextSeq
    }

    private companion object {
        const val SAMPLE_RATE_HZ = 16_000
        const val FRAME_SAMPLES = 1_600 // 100 ms at 16 kHz for snappy waveform updates
        const val CHUNK_SAMPLES = 3_200 // 200 ms at 16 kHz per uploaded PCM chunk
        const val BUFFER_MULTIPLIER = 2
        const val CHANNEL_CONFIG = AudioFormat.CHANNEL_IN_MONO
        const val AUDIO_ENCODING = AudioFormat.ENCODING_PCM_16BIT
    }
}

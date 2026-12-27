import Foundation

/// Constants and bounded FIFO PCM16LE ring buffer for `<150 ms` instant local dictation capture
/// and offline retryable retention (16 kHz mono 16-bit = 32,000 bytes/sec, max 120s = 3,840,000 bytes).
enum VoicePreBufferConstants {
    static let sampleRateHz = 16_000
    static let bytesPerSample = 2
    static let bytesPerSecond = sampleRateHz * bytesPerSample
    static let maxSeconds = 120
    static let maxBytes = bytesPerSecond * maxSeconds
}

struct VoiceRingBufferStats: Equatable, Sendable {
    var bufferedBytes: Int = 0
    var chunkCount: Int = 0
    var durationMs: Int = 0
    var truncated: Bool = false
}

/// Retained offline dictation audio awaiting a host reconnect so speech is never silently discarded.
struct PendingRetryDictation: Equatable, Sendable {
    let target: DictationTarget
    let bufferedBytes: Int
    let bufferedDurationMs: Int
    let reason: String
}

/// Bounded in-memory FIFO ring buffer for 16 kHz mono PCM16LE chunks.
struct VoicePcmRingBuffer: Sendable {
    let maxBytes: Int
    private var chunks: [VoiceAudioChunk] = []
    private(set) var totalBytes: Int = 0
    private(set) var truncated: Bool = false

    init(maxBytes: Int = VoicePreBufferConstants.maxBytes) {
        let step = VoicePreBufferConstants.bytesPerSample
        let aligned = max(step, maxBytes - (maxBytes % step))
        self.maxBytes = aligned
    }

    var isEmpty: Bool { chunks.isEmpty }

    var stats: VoiceRingBufferStats {
        VoiceRingBufferStats(
            bufferedBytes: totalBytes,
            chunkCount: chunks.count,
            durationMs: Self.bytesToDurationMs(totalBytes),
            truncated: truncated
        )
    }

    mutating func append(_ chunk: VoiceAudioChunk) -> VoiceRingBufferStats {
        guard !chunk.data.isEmpty else { return stats }
        let normalized = trimOversized(chunk)
        if normalized.data.count < chunk.data.count {
            truncated = true
        }
        while totalBytes + normalized.data.count > maxBytes, !chunks.isEmpty {
            let dropped = chunks.removeFirst()
            totalBytes -= dropped.data.count
            truncated = true
        }
        chunks.append(normalized)
        totalBytes += normalized.data.count
        return stats
    }

    mutating func drain() -> [VoiceAudioChunk] {
        guard !chunks.isEmpty else { return [] }
        let out = chunks
        chunks.removeAll(keepingCapacity: false)
        totalBytes = 0
        truncated = false
        return out
    }

    func snapshot() -> [VoiceAudioChunk] { chunks }

    mutating func clear() {
        chunks.removeAll(keepingCapacity: false)
        totalBytes = 0
        truncated = false
    }

    private func trimOversized(_ chunk: VoiceAudioChunk) -> VoiceAudioChunk {
        guard chunk.data.count > maxBytes else { return chunk }
        let keep = maxBytes - (maxBytes % VoicePreBufferConstants.bytesPerSample)
        let rawStart = chunk.data.count - keep
        let start = rawStart - (rawStart % VoicePreBufferConstants.bytesPerSample)
        let tail = Data(chunk.data[start...])
        return VoiceAudioChunk(data: tail, rmsLevel: chunk.rmsLevel, sequence: chunk.sequence)
    }

    static func bytesToDurationMs(_ bytes: Int) -> Int {
        guard bytes > 0 else { return 0 }
        return Int((Int64(bytes) * 1_000) / Int64(VoicePreBufferConstants.bytesPerSecond))
    }
}

/// Holds both the pre-connection upload queue and a bounded session copy for offline retry.
/// Accessed solely on `@MainActor` alongside `VoiceStore` so flush ordering is strictly FIFO.
@MainActor
final class BufferedVoiceAudio {
    private var pendingUpload: VoicePcmRingBuffer
    private var retained: VoicePcmRingBuffer
    private var attached = false

    init(maxBytes: Int = VoicePreBufferConstants.maxBytes) {
        pendingUpload = VoicePcmRingBuffer(maxBytes: maxBytes)
        retained = VoicePcmRingBuffer(maxBytes: maxBytes)
    }

    func record(_ chunk: VoiceAudioChunk) -> (stats: VoiceRingBufferStats, shouldStreamNow: Bool) {
        let stats = retained.append(chunk)
        if attached {
            return (stats, true)
        }
        _ = pendingUpload.append(chunk)
        return (stats, false)
    }

    func attachAndDrain() -> [VoiceAudioChunk] {
        attached = true
        return pendingUpload.drain()
    }

    /// Queues everything kept so far again, for a host that has heard none of it.
    func rewind() {
        attached = false
        pendingUpload = retained
    }

    func retainedSnapshot() -> [VoiceAudioChunk] { retained.snapshot() }

    var retainedStats: VoiceRingBufferStats { retained.stats }

    func clear() {
        attached = false
        pendingUpload.clear()
        retained.clear()
    }
}

extension VoiceWireError {
    static func isTransientConnectionError(_ error: Error) -> Bool {
        if isUnsupportedRpc(error) { return false }
        let msg = error.localizedDescription.lowercased()
        return msg.contains("disconnect")
            || msg.contains("offline")
            || msg.contains("closed")
            || msg.contains("unreachable")
            || msg.contains("timeout")
            || msg.contains("connection")
    }
}

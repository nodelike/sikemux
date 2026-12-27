@preconcurrency import AVFoundation
import Foundation

/// Builds the `AVAudioNodeTapBlock` outside `@MainActor` isolation so Swift 6 does not assert
/// the main queue when `AVAudioEngine` invokes the tap on its background realtime-messenger queue.
enum VoiceAudioTap {
    nonisolated static func makeTapBlock(
        inputFormat: AVAudioFormat,
        format: VoiceAudioFormat,
        nextSequence: @escaping @Sendable () -> UInt64,
        onChunk: @escaping @Sendable (VoiceAudioChunk) -> Void
    ) -> AVAudioNodeTapBlock? {
        guard inputFormat.sampleRate > 0, inputFormat.channelCount > 0 else { return nil }
        guard
            let targetFormat = AVAudioFormat(
                commonFormat: .pcmFormatInt16,
                sampleRate: Double(format.sampleRateHz),
                channels: AVAudioChannelCount(format.channels),
                interleaved: true
            ),
            let converter = AVAudioConverter(from: inputFormat, to: targetFormat)
        else {
            return nil
        }

        return { buffer, _ in
            let rms = computeRms(buffer)
            guard let data = convertToPcm16(buffer: buffer, converter: converter, target: targetFormat) else {
                return
            }
            let chunk = VoiceAudioChunk(data: data, rmsLevel: rms, sequence: nextSequence())
            onChunk(chunk)
        }
    }

    nonisolated static func computeRms(_ buffer: AVAudioPCMBuffer) -> Float {
        guard let samples = buffer.floatChannelData?[0] else { return 0 }
        let count = Int(buffer.frameLength)
        guard count > 0 else { return 0 }
        var sum: Float = 0
        for i in 0..<count {
            let s = samples[i]
            sum += s * s
        }
        return VoiceAudioLevel.fromRms(sqrt(sum / Float(count)))
    }

    nonisolated static func convertToPcm16(
        buffer: AVAudioPCMBuffer,
        converter: AVAudioConverter,
        target: AVAudioFormat
    ) -> Data? {
        guard buffer.frameLength > 0, buffer.format.sampleRate > 0 else { return nil }
        let ratio = target.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount(max(1, Int(ceil(Double(buffer.frameLength) * ratio)) + 32))
        guard let out = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return nil }
        final class FeedState: @unchecked Sendable {
            var fed = false
        }
        let state = FeedState()
        var err: NSError?
        converter.convert(to: out, error: &err) { _, status in
            if state.fed {
                status.pointee = .noDataNow
                return nil
            }
            state.fed = true
            status.pointee = .haveData
            return buffer
        }
        guard err == nil, out.frameLength > 0, let ptr = out.int16ChannelData?[0] else { return nil }
        return Data(bytes: ptr, count: Int(out.frameLength) * MemoryLayout<Int16>.size)
    }
}

@preconcurrency import AVFoundation
import Foundation

private final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var value: UInt64 = 0

    func next() -> UInt64 {
        lock.withLock {
            value += 1
            return value
        }
    }
}

private struct TapBox: @unchecked Sendable {
    let invoke: AVAudioNodeTapBlock
}

/// Mirrors `AVAudioCaptureEngine.start`: constructs the tap block inside `@MainActor` isolation
/// and expects `AVAudioEngine` to invoke it on a background dispatch queue without trapping.
@MainActor
private final class MainActorTapHost {
    let counter = Counter()
    var received: [VoiceAudioChunk] = []

    func buildTap(inputFormat: AVAudioFormat) -> TapBox {
        let counter = self.counter
        guard
            let block = VoiceAudioTap.makeTapBlock(
                inputFormat: inputFormat,
                format: .pcm16kMono,
                nextSequence: { counter.next() },
                onChunk: { [weak self] chunk in
                    DispatchQueue.main.async { [weak self] in
                        MainActor.assumeIsolated {
                            self?.received.append(chunk)
                        }
                    }
                }
            )
        else {
            fatalError("expected tap block for valid 48 kHz mono float format")
        }
        return TapBox(invoke: block)
    }
}

private func makeSineBuffer(format: AVAudioFormat, frames: AVAudioFrameCount) -> AVAudioPCMBuffer {
    let capacity = max(1, frames)
    guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else {
        fatalError("could not allocate PCM buffer")
    }
    buffer.frameLength = frames
    guard frames > 0 else { return buffer }
    guard let samples = buffer.floatChannelData?[0] else {
        fatalError("missing float channel data")
    }
    let sampleRate = Float(format.sampleRate)
    for i in 0..<Int(frames) {
        samples[i] = 0.25 * sinf(2 * .pi * 440 * Float(i) / sampleRate)
    }
    return buffer
}

@main
enum VoiceCaptureCheck {
    static func main() async {
        guard let inputFormat = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 1) else {
            fatalError("could not create 48 kHz input format")
        }

        // 1. Tap created inside `@MainActor` must execute cleanly on a background audio queue under Swift 6.
        let host = await MainActor.run { MainActorTapHost() }
        let tap = await MainActor.run { host.buildTap(inputFormat: inputFormat) }

        let buffer1 = makeSineBuffer(format: inputFormat, frames: 4_800)
        let buffer2 = makeSineBuffer(format: inputFormat, frames: 4_800)
        let emptyBuffer = makeSineBuffer(format: inputFormat, frames: 0)
        let when = AVAudioTime(sampleTime: 0, atRate: 48_000)

        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.global(qos: .userInteractive).async {
                precondition(!Thread.isMainThread, "tap test must run off the main thread")
                tap.invoke(buffer1, when)
                tap.invoke(emptyBuffer, when)
                tap.invoke(buffer2, when)
                DispatchQueue.main.async {
                    continuation.resume()
                }
            }
        }

        let chunks = await MainActor.run { host.received }
        precondition(chunks.count == 2, "expected 2 non-empty chunks, got \(chunks.count)")
        precondition(chunks[0].sequence == 1 && chunks[1].sequence == 2, "unexpected sequence numbers")
        precondition(chunks[0].rmsLevel > 0.3, "expected audible sine RMS, got \(chunks[0].rmsLevel)")
        precondition(
            !chunks[0].data.isEmpty && chunks[0].data.count.isMultiple(of: 2),
            "expected non-empty PCM16LE chunk, got \(chunks[0].data.count)"
        )
        precondition(
            chunks[1].data.count >= 2_800 && chunks[1].data.count.isMultiple(of: 2),
            "expected ~100ms of 16kHz PCM16LE on steady-state chunk, got \(chunks[1].data.count)"
        )

        print("ok")
    }
}

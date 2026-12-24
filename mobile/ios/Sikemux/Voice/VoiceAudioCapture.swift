@preconcurrency import AVFoundation
import Foundation

/// Captures 16 kHz mono PCM16LE audio via `AVAudioEngine` and streams compact frames to `VoiceStore`.
/// Runs zero work when idle and tears down its engine cleanly on stop, cancel, or audio interruption.
@MainActor
final class AVAudioCaptureEngine: VoiceAudioCaptureEngine {
    let format = VoiceAudioFormat.pcm16kMono

    private var engine: AVAudioEngine?
    private var handler: (@MainActor (VoiceCaptureEvent) -> Void)?
    private var interruptionObserver: NSObjectProtocol?
    private var running = false
    private var captureGeneration: UInt64 = 0
    private let sequenceCounter = SequenceCounter()

    private final class SequenceCounter: @unchecked Sendable {
        private let lock = NSLock()
        private var value: UInt64 = 0

        func reset() {
            lock.withLock { value = 0 }
        }

        func next() -> UInt64 {
            lock.withLock {
                value += 1
                return value
            }
        }
    }

    func start(onEvent: @escaping @MainActor (VoiceCaptureEvent) -> Void) async throws(VoiceCaptureProblem) {
        try await start(mode: .spokenAudio, onEvent: onEvent)
    }

    func start(
        mode: AVAudioSession.Mode,
        onEvent: @escaping @MainActor (VoiceCaptureEvent) -> Void
    ) async throws(VoiceCaptureProblem) {
        stop()

        let granted = await requestMicPermission()
        guard granted else { throw .microphoneDenied }

        #if targetEnvironment(simulator)
            // Simulator audio inputs often lack a live mic hardware route; surface a clean problem if unavailable.
            let session = AVAudioSession.sharedInstance()
            if session.availableInputs?.isEmpty ?? true {
                throw .noMicrophone
            }
        #endif

        do {
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(
                .playAndRecord,
                mode: mode,
                options: [.defaultToSpeaker, .allowBluetoothHFP]
            )
            try session.setActive(true, options: .notifyOthersOnDeactivation)
        } catch {
            throw .failed(error.localizedDescription)
        }

        let engine = AVAudioEngine()
        let input = engine.inputNode
        let inputFormat = input.outputFormat(forBus: 0)
        guard inputFormat.sampleRate > 0, inputFormat.channelCount > 0 else {
            throw .noMicrophone
        }

        guard
            let targetFormat = AVAudioFormat(
                commonFormat: .pcmFormatInt16,
                sampleRate: Double(format.sampleRateHz),
                channels: AVAudioChannelCount(format.channels),
                interleaved: true
            ),
            let converter = AVAudioConverter(from: inputFormat, to: targetFormat)
        else {
            throw .unavailable
        }

        self.engine = engine
        self.handler = onEvent
        self.running = true
        captureGeneration &+= 1
        let gen = captureGeneration
        sequenceCounter.reset()

        observeInterruptions()

        let bufferFrames = AVAudioFrameCount(max(1024, Int(inputFormat.sampleRate * 0.10)))
        input.installTap(onBus: 0, bufferSize: bufferFrames, format: inputFormat) { [weak self] buffer, _ in
            guard let self else { return }
            let rms = Self.computeRms(buffer)
            guard let data = Self.convertToPcm16(buffer: buffer, converter: converter, target: targetFormat) else {
                return
            }
            let seq = self.sequenceCounter.next()
            let chunk = VoiceAudioChunk(data: data, rmsLevel: rms, sequence: seq)
            DispatchQueue.main.async { [weak self] in
                MainActor.assumeIsolated {
                    guard let self, self.running, self.captureGeneration == gen else { return }
                    self.handler?(.chunk(chunk))
                }
            }
        }

        do {
            engine.prepare()
            try engine.start()
        } catch {
            cleanupEngine()
            throw .failed(error.localizedDescription)
        }
    }

    func stop() {
        let wasRunning = running
        let gen = captureGeneration
        teardownEngineHardware()
        guard wasRunning else {
            running = false
            handler = nil
            return
        }
        // Let any final tap chunk already queued on the main queue deliver in FIFO order before closing.
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                guard self.captureGeneration == gen else { return }
                let callback = self.handler
                self.running = false
                self.handler = nil
                callback?(.ended(nil))
            }
        }
    }

    func cancel() {
        captureGeneration &+= 1
        cleanupEngine()
        handler = nil
    }

    private func cleanupEngine() {
        running = false
        teardownEngineHardware()
    }

    private func teardownEngineHardware() {
        if let observer = interruptionObserver {
            NotificationCenter.default.removeObserver(observer)
            interruptionObserver = nil
        }
        if let engine {
            engine.inputNode.removeTap(onBus: 0)
            engine.stop()
        }
        engine = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    private func observeInterruptions() {
        interruptionObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: nil,
            queue: .main
        ) { [weak self] note in
            let rawType = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            guard rawType == AVAudioSession.InterruptionType.began.rawValue else { return }
            Task { @MainActor [weak self] in
                guard let self, self.running else { return }
                let callback = self.handler
                self.cleanupEngine()
                self.handler = nil
                callback?(.ended(.failed(String(localized: "Audio was interrupted."))))
            }
        }
    }

    private func requestMicPermission() async -> Bool {
        switch AVAudioApplication.shared.recordPermission {
        case .granted:
            return true
        case .denied:
            return false
        case .undetermined:
            return await withCheckedContinuation { continuation in
                AVAudioApplication.requestRecordPermission { allowed in
                    continuation.resume(returning: allowed)
                }
            }
        @unknown default:
            return false
        }
    }

    private nonisolated static func computeRms(_ buffer: AVAudioPCMBuffer) -> Float {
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

    private nonisolated static func convertToPcm16(
        buffer: AVAudioPCMBuffer,
        converter: AVAudioConverter,
        target: AVAudioFormat
    ) -> Data? {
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

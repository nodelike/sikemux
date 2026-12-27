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
    private var startToken: UInt64 = 0
    private var stoppingGeneration: UInt64?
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
        startToken &+= 1
        let token = startToken

        let granted = await requestMicPermission()
        guard startToken == token else { return }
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

        let nextGeneration = captureGeneration &+ 1
        let sequenceCounter = self.sequenceCounter
        guard
            let tapBlock = VoiceAudioTap.makeTapBlock(
                inputFormat: inputFormat,
                format: format,
                nextSequence: { sequenceCounter.next() },
                onChunk: { [weak self] chunk in
                    DispatchQueue.main.async { [weak self] in
                        MainActor.assumeIsolated {
                            guard let self, self.running, self.captureGeneration == nextGeneration else { return }
                            self.handler?(.chunk(chunk))
                        }
                    }
                }
            )
        else {
            throw .unavailable
        }

        self.engine = engine
        self.handler = onEvent
        self.running = true
        self.stoppingGeneration = nil
        captureGeneration = nextGeneration
        sequenceCounter.reset()

        observeInterruptions()

        let bufferFrames = AVAudioFrameCount(max(1024, Int(inputFormat.sampleRate * 0.10)))
        input.installTap(onBus: 0, bufferSize: bufferFrames, format: inputFormat, block: tapBlock)

        do {
            engine.prepare()
            try engine.start()
        } catch {
            cleanupEngine()
            handler = nil
            throw .failed(error.localizedDescription)
        }
    }

    func stop() {
        startToken &+= 1
        let wasRunning = running
        let gen = captureGeneration
        teardownEngineHardware()
        guard wasRunning else {
            running = false
            handler = nil
            stoppingGeneration = nil
            return
        }
        guard stoppingGeneration != gen else { return }
        stoppingGeneration = gen
        // Let any final tap chunk already queued on the main queue deliver in FIFO order before closing.
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                guard self.captureGeneration == gen else { return }
                let callback = self.handler
                self.running = false
                self.handler = nil
                self.stoppingGeneration = nil
                callback?(.ended(nil))
            }
        }
    }

    func cancel() {
        startToken &+= 1
        captureGeneration &+= 1
        stoppingGeneration = nil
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
            return await AVAudioApplication.requestRecordPermission()
        @unknown default:
            return false
        }
    }
}

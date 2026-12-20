import AVFoundation
import Speech

/// Dictation on the phone itself: the microphone through `AVAudioEngine` into Apple's recognizer, on the device when
/// its language is installed there and through Apple's service otherwise.
@MainActor
final class NativeSpeechDictationEngine: VoiceDictationEngine {
    private let audio = AVAudioEngine()
    private let feed = RequestFeed()
    private var recognizer: SFSpeechRecognizer?
    private var task: SFSpeechRecognitionTask?
    private var onEvent: (@MainActor (DictationEvent) -> Void)?
    private var interruption: NSObjectProtocol?
    /// Bumped per recognition task, so a cancelled task's late answers are dropped.
    private var generation = 0
    /// Text of segments the recognizer already closed; it closes one about each minute, or after a long silence.
    private var settled = ""
    private var current = ""
    private var finishing = false
    private var silentRestarts = 0
    private var tapped = false

    func start(onEvent: @escaping @MainActor (DictationEvent) -> Void) async throws(DictationProblem) {
        try await Self.authorize()
        guard let recognizer = SFSpeechRecognizer(locale: .current) ?? SFSpeechRecognizer(), recognizer.isAvailable
        else { throw .unavailable }
        self.recognizer = recognizer
        settled = ""
        current = ""
        finishing = false
        silentRestarts = 0

        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playAndRecord, mode: .measurement, options: [.duckOthers, .defaultToSpeaker])
            try session.setActive(true, options: .notifyOthersOnDeactivation)
        } catch {
            throw .noMicrophone
        }
        let input = audio.inputNode
        let format = input.outputFormat(forBus: 0)
        guard session.isInputAvailable, format.sampleRate > 0, format.channelCount > 0 else {
            Self.release(session)
            throw .noMicrophone
        }

        self.onEvent = onEvent
        recognize()
        input.installTap(onBus: 0, bufferSize: 1024, format: format, block: Self.tap(feed: feed, owner: self))
        tapped = true
        audio.prepare()
        do {
            try audio.start()
        } catch {
            teardown()
            throw .noMicrophone
        }
        watchInterruptions()
    }

    func finish() {
        guard onEvent != nil, !finishing else { return }
        finishing = true
        stopAudio()
        feed.end()
        let ending = generation
        // The recognizer sometimes never sends a last answer, so stop waiting for it soon.
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(1500))
            guard let self, self.generation == ending, self.onEvent != nil else { return }
            self.end(nil)
        }
    }

    func cancel() {
        onEvent = nil
        teardown()
    }

    /// Starts a recognition task on a fresh request the microphone feeds from now on.
    private func recognize() {
        guard let recognizer else { return }
        generation += 1
        task?.cancel()
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        request.taskHint = .dictation
        request.addsPunctuation = true
        request.requiresOnDeviceRecognition = recognizer.supportsOnDeviceRecognition
        feed.use(request)
        task = recognizer.recognitionTask(
            with: request, resultHandler: Self.handler(owner: self, generation: generation))
    }

    private func heard(_ text: String?, isFinal: Bool, error: (any Error)?, generation: Int) {
        guard generation == self.generation, let onEvent else { return }
        if let text {
            current = text
            if !text.isEmpty { silentRestarts = 0 }
            onEvent(.transcript(transcript))
        }
        guard isFinal || error != nil else { return }
        if finishing {
            end(nil)
            return
        }
        settled = transcript
        current = ""
        let silent = (error as NSError?).map(Self.isSilence) ?? false
        if let error, !silent {
            end(settled.isEmpty ? .failed(error.localizedDescription) : nil)
            return
        }
        if silent { silentRestarts += 1 }
        // Long quiet stretches stop it rather than keep the microphone open on nothing.
        if silentRestarts > 2 {
            end(nil)
        } else {
            recognize()
        }
    }

    fileprivate func level(_ value: Float) {
        guard !finishing else { return }
        onEvent?(.level(value))
    }

    private var transcript: String { Dictation.joined(settled, current) }

    private func interrupted() {
        guard onEvent != nil else { return }
        finish()
    }

    private func end(_ problem: DictationProblem?) {
        let onEvent = onEvent
        self.onEvent = nil
        teardown()
        onEvent?(.ended(problem))
    }

    private func teardown() {
        generation += 1
        task?.cancel()
        task = nil
        feed.end()
        stopAudio()
        if let interruption { NotificationCenter.default.removeObserver(interruption) }
        interruption = nil
        Self.release(AVAudioSession.sharedInstance())
    }

    private func stopAudio() {
        audio.stop()
        if tapped { audio.inputNode.removeTap(onBus: 0) }
        tapped = false
    }

    private func watchInterruptions() {
        interruption = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification, object: nil, queue: .main
        ) { [weak self] note in
            let began =
                (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt)
                == AVAudioSession.InterruptionType.began.rawValue
            guard began else { return }
            MainActor.assumeIsolated { self?.interrupted() }
        }
    }

    private static func release(_ session: AVAudioSession) {
        try? session.setActive(false, options: .notifyOthersOnDeactivation)
    }

    /// The recognizer's "no speech detected", which ends a segment after a quiet stretch.
    private nonisolated static func isSilence(_ error: NSError) -> Bool {
        error.domain == "kAFAssistantErrorDomain" && error.code == 1110
    }

    private static func authorize() async throws(DictationProblem) {
        switch AVAudioApplication.shared.recordPermission {
        case .denied: throw .microphoneDenied
        case .undetermined:
            guard await AVAudioApplication.requestRecordPermission() else { throw .microphoneDenied }
        default: break
        }
        var speech = SFSpeechRecognizer.authorizationStatus()
        if speech == .notDetermined { speech = await requestSpeech() }
        switch speech {
        case .authorized: break
        case .restricted: throw .unavailable
        default: throw .speechDenied
        }
    }

    // The callbacks below run on the audio and recognizer threads, so they are made away from the main actor.

    private nonisolated static func requestSpeech() async -> SFSpeechRecognizerAuthorizationStatus {
        await withCheckedContinuation { done in
            SFSpeechRecognizer.requestAuthorization { done.resume(returning: $0) }
        }
    }

    private nonisolated static func tap(feed: RequestFeed, owner: NativeSpeechDictationEngine) -> AVAudioNodeTapBlock {
        { buffer, _ in
            feed.append(buffer)
            let value = loudness(buffer)
            Task { @MainActor in owner.level(value) }
        }
    }

    private nonisolated static func handler(
        owner: NativeSpeechDictationEngine, generation: Int
    ) -> (SFSpeechRecognitionResult?, (any Error)?) -> Void {
        { result, error in
            let text = result?.bestTranscription.formattedString
            let isFinal = result?.isFinal ?? false
            Task { @MainActor in owner.heard(text, isFinal: isFinal, error: error, generation: generation) }
        }
    }

    /// The buffer's RMS on a scale from quiet room (-50 dB) to raised voice (-10 dB), as 0 to 1.
    private nonisolated static func loudness(_ buffer: AVAudioPCMBuffer) -> Float {
        guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return 0 }
        let count = Int(buffer.frameLength)
        var sum: Float = 0
        for index in 0..<count { sum += samples[index] * samples[index] }
        let rms = (sum / Float(count)).squareRoot()
        let decibels = 20 * log10(max(rms, 0.000_01))
        return min(max((decibels + 50) / 40, 0), 1)
    }
}

/// The request the microphone's buffers go to, swapped when the recognizer starts a new segment.
private final class RequestFeed: @unchecked Sendable {
    private let lock = NSLock()
    private var request: SFSpeechAudioBufferRecognitionRequest?

    func use(_ next: SFSpeechAudioBufferRecognitionRequest) {
        lock.withLock {
            request?.endAudio()
            request = next
        }
    }

    func append(_ buffer: AVAudioPCMBuffer) {
        lock.withLock { request?.append(buffer) }
    }

    func end() {
        lock.withLock {
            request?.endAudio()
            request = nil
        }
    }
}

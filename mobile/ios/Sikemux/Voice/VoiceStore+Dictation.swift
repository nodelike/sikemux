import Foundation
import SikemuxCore

extension VoiceStore {
    private static let listenConnectWaitSeconds: TimeInterval = 120
    private static let stopConnectGraceSeconds: TimeInterval = 4
    private static let retryConnectWaitSeconds: TimeInterval = 8

    /// The dictation in `target`'s composer, if words are being spoken into it.
    func dictation(in target: DictationTarget) -> VoiceDictationState? {
        dictation.isActive && target.sameComposer(as: dictation.target) ? dictation : nil
    }

    /// Starts quick dictation (PR 3 sheet) with `<150 ms` local PCM16LE pre-buffer. Never auto-sends.
    func startQuickDictation(
        _ target: DictationTarget,
        onTranscript: @escaping @MainActor (String) -> Void
    ) {
        beginDictation(target, draft: nil, onDictated: {}, onQuickTranscript: onTranscript)
    }

    /// Listens immediately (`<150 ms`) for the composer `target`, buffering locally if the host
    /// is still reconnecting. Another composer still listening first finishes into its own draft.
    func startDictation(_ target: DictationTarget, into draft: ComposerDraft, onDictated: @escaping () -> Void = {}) {
        beginDictation(target, draft: draft, onDictated: onDictated, onQuickTranscript: nil)
    }

    private func beginDictation(
        _ target: DictationTarget,
        draft: ComposerDraft?,
        onDictated: @escaping () -> Void,
        onQuickTranscript: (@MainActor (String) -> Void)?
    ) {
        if dictation.isActive {
            guard dictation(in: target) == nil else { return }
            nextDictation = { [weak self] in
                self?.beginDictation(target, draft: draft, onDictated: onDictated, onQuickTranscript: onQuickTranscript)
            }
            finishDictation()
            return
        }
        if call != nil { endCall() }
        if Hub.shared.device(target.core)?.access == .watch {
            failDictation(String(localized: "This phone only has watch access to this host."), in: target)
            return
        }
        discardPendingDictation()

        dictationAttempt &+= 1
        let attempt = dictationAttempt
        let buffer = BufferedVoiceAudio()
        dictationBuffer = buffer
        dictatedDraft = draft
        self.onDictated = onDictated
        self.onQuickTranscript = onQuickTranscript
        dictationUploadError = nil

        let openNow = VoiceDictationWireClient.openWritableConnection(core: target.core)
        dictation = VoiceDictationState(
            phase: .recording, target: target, startedAt: Date(), rmsLevel: 0.15, connectingHost: openNow == nil)
        Haptics.tap()

        Task { [weak self] in
            guard let self else { return }
            do {
                try await capture.start(mode: .spokenAudio) { [weak self] event in
                    self?.handleDictationEvent(event, attempt: attempt, buffer: buffer)
                }
            } catch {
                let problem = error as? VoiceCaptureProblem
                let msg = problem?.message ?? error.localizedDescription
                if dictationAttempt == attempt {
                    cleanupDictationRuntime(clearRetained: true)
                    failDictation(msg, opensSettings: problem?.opensSettings ?? false, in: target)
                }
            }
        }

        dictationConnectTask?.cancel()
        dictationConnectTask = Task { [weak self] in
            await self?.establishRemoteDictation(attempt: attempt, target: target, buffer: buffer)
        }
    }

    /// Points quick dictation at another project while the microphone stays open: the new host hears it from the start.
    func retargetQuickDictation(to target: DictationTarget) {
        guard let old = dictation.target, old.isQuick, old != target else { return }
        if let pending = dictation.retryPending {
            retainedDictation = retainedDictation?.withTarget(target)
            dictation.target = target
            dictation.phase = .retryPending(
                PendingRetryDictation(
                    target: target, bufferedBytes: pending.bufferedBytes,
                    bufferedDurationMs: pending.bufferedDurationMs, reason: pending.reason))
            return
        }
        guard dictation.phase == .recording, let buffer = dictationBuffer else { return }
        dictationConnectTask?.cancel()
        dictationUploadChain?.cancel()
        dictationUploadChain = nil
        dictationUploadError = nil
        if let sessionId = dictation.sessionId,
            let connection = VoiceDictationWireClient.openWritableConnection(core: old.core)
        {
            VoiceDictationWireClient.discardRemoteSession(connection: connection, sessionId: sessionId)
        }
        dictation.target = target
        dictation.sessionId = nil
        dictation.partialText = ""
        dictation.connectingHost = VoiceDictationWireClient.openWritableConnection(core: target.core) == nil
        buffer.rewind()
        let attempt = dictationAttempt
        dictationConnectTask = Task { [weak self] in
            await self?.establishRemoteDictation(attempt: attempt, target: target, buffer: buffer)
        }
    }

    /// Finishes the dictation if it is `target`'s, as when its screen is left: what was said stays in the draft.
    func finishDictation(in target: DictationTarget) {
        if dictation(in: target) != nil { finishDictation() }
    }

    func finishQuickDictation() { finishDictation() }

    /// Stops listening and delivers the transcript into the draft or quick-dictation callback.
    func finishDictation(then: @escaping @MainActor () -> Void = {}) {
        guard dictation.phase == .recording, let target = dictation.target else { return }
        let attempt = dictationAttempt
        let sessionId = dictation.sessionId
        let draft = dictatedDraft
        let onDictated = onDictated
        let onQuick = onQuickTranscript
        let buffer = dictationBuffer
        dictatedDraft = nil
        self.onDictated = {}
        onQuickTranscript = nil
        dictationBuffer = nil
        dictationConnectTask?.cancel()
        dictationConnectTask = nil

        capture.stop()
        dictation.phase = .polishing
        Haptics.select()

        dictationFlushTask = Task { [weak self] in
            guard let self else { return }
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                DispatchQueue.main.async { continuation.resume() }
            }
            guard dictationAttempt == attempt, !Task.isCancelled else { return }

            let retainedChunks = buffer?.retainedSnapshot() ?? []
            let retainedStats = buffer?.retainedStats ?? VoiceRingBufferStats()
            let payload = RetainedDictationPayload(
                target: target, chunks: retainedChunks, totalBytes: retainedStats.bufferedBytes,
                durationMs: retainedStats.durationMs, draft: draft, onDictated: onDictated,
                then: then, onQuickTranscript: onQuick)

            if let sessionId {
                await finishLiveDictation(attempt: attempt, sessionId: sessionId, payload: payload, buffer: buffer)
            } else if !retainedChunks.isEmpty {
                await uploadRetainedAndDeliver(
                    attempt: attempt, payload: payload, waitSeconds: Self.stopConnectGraceSeconds
                )
            } else {
                let next = nextDictation
                cancelDictation()
                next?()
            }
        }
    }

    /// Retries uploading buffered dictation audio captured while the host was unreachable.
    func retryPendingDictation(onTranscript: (@MainActor (String) -> Void)? = nil) {
        guard !dictation.isActive, let retained = retainedDictation else { return }
        let effective = retained.withQuickCallback(onTranscript)
        dictationAttempt &+= 1
        let attempt = dictationAttempt
        retainedDictation = nil
        dictation = VoiceDictationState(
            phase: .polishing, target: effective.target, startedAt: Date(), connectingHost: true,
            bufferedBytes: effective.totalBytes, bufferedDurationMs: effective.durationMs)
        dictationFlushTask = Task { [weak self] in
            guard let self else { return }
            let watch = VoiceDictationWireClient.watchAndRetryHost(core: effective.target.core)
            defer { watch.cancel() }
            await uploadRetainedAndDeliver(
                attempt: attempt, payload: effective, waitSeconds: Self.retryConnectWaitSeconds)
        }
    }

    func discardPendingDictation() {
        retainedDictation = nil
        if case .retryPending = dictation.phase { dictation = VoiceDictationState() }
    }

    func cancelDictation() {
        dictationAttempt &+= 1
        nextDictation = nil
        let oldCore = dictation.target?.core
        let oldSession = dictation.sessionId
        cleanupDictationRuntime(clearRetained: true)
        dictation = VoiceDictationState()
        if let oldCore, let oldSession,
            let connection = VoiceDictationWireClient.openWritableConnection(core: oldCore)
        {
            VoiceDictationWireClient.discardRemoteSession(connection: connection, sessionId: oldSession)
        }
    }

    func dismissDictationError() {
        if case .error = dictation.phase { dictation = VoiceDictationState() }
    }

    // MARK: - Pre-Buffer & Upload Mechanics

    private func establishRemoteDictation(
        attempt: UInt64,
        target: DictationTarget,
        buffer: BufferedVoiceAudio
    ) async {
        guard !Task.isCancelled, dictation.target == target else { return }
        dictationHostWatch?.cancel()
        dictationHostWatch = VoiceDictationWireClient.watchAndRetryHost(core: target.core)
        let outcome = await VoiceDictationWireClient.establishSession(
            target: target, format: capture.format, polish: config.polishEnabled,
            waitSeconds: Self.listenConnectWaitSeconds
        ) { [weak self] in
            guard let self else { return false }
            return !Task.isCancelled && dictationAttempt == attempt && dictation.phase == .recording
                && dictation.target == target
        }
        switch outcome {
        case .started(let sessionId):
            dictation.sessionId = sessionId
            dictation.connectingHost = false
            for buffered in buffer.attachAndDrain() {
                enqueueAudioChunk(buffered, core: target.core, sessionId: sessionId, attempt: attempt)
            }
        case .fatal(let msg):
            cleanupDictationRuntime(clearRetained: true)
            failDictation(msg, in: target)
        case .keepBuffering:
            break
        }
    }

    private func handleDictationEvent(
        _ event: VoiceCaptureEvent,
        attempt: UInt64,
        buffer: BufferedVoiceAudio
    ) {
        guard dictationAttempt == attempt, dictation.phase == .recording || dictation.phase == .polishing else {
            return
        }
        switch event {
        case .chunk(let chunk):
            dictation.rmsLevel = chunk.rmsLevel
            let (stats, shouldStream) = buffer.record(chunk)
            dictation.bufferedBytes = stats.bufferedBytes
            dictation.bufferedDurationMs = stats.durationMs
            dictation.bufferTruncated = stats.truncated
            if shouldStream, let sessionId = dictation.sessionId, let core = dictation.target?.core {
                enqueueAudioChunk(chunk, core: core, sessionId: sessionId, attempt: attempt)
            }
        case .level(let rms):
            dictation.rmsLevel = rms
        case .ended(let problem):
            if let problem {
                cleanupDictationRuntime(clearRetained: true)
                failDictation(problem.message, opensSettings: problem.opensSettings, in: dictation.target)
            }
        }
    }

    private func enqueueAudioChunk(
        _ chunk: VoiceAudioChunk,
        core: String,
        sessionId: String,
        attempt: UInt64
    ) {
        guard let connection = VoiceDictationWireClient.openWritableConnection(core: core) else { return }
        let previous = dictationUploadChain
        dictationUploadChain = Task { [weak self] in
            await previous?.value
            guard let self, !Task.isCancelled, dictationAttempt == attempt else { return }
            do {
                if let partial = try await VoiceDictationWireClient.sendAudioChunk(
                    connection: connection, sessionId: sessionId, chunk: chunk, sequence: chunk.sequence, isFinal: false
                ), dictation.sessionId == sessionId {
                    dictation.partialText = partial
                }
            } catch {
                if dictation.sessionId == sessionId, dictationUploadError == nil {
                    dictationUploadError = VoiceWireError.format(
                        error, fallback: String(localized: "Could not stream audio to host."))
                }
            }
        }
    }

    private func finishLiveDictation(
        attempt: UInt64,
        sessionId: String,
        payload: RetainedDictationPayload,
        buffer: BufferedVoiceAudio?
    ) async {
        let pendingUploads = dictationUploadChain
        dictationUploadChain = nil
        await pendingUploads?.value
        let uploadError = dictationUploadError
        dictationUploadError = nil
        guard dictationAttempt == attempt, !Task.isCancelled else { return }

        let outcome = await VoiceDictationWireClient.finishLiveSession(
            sessionId: sessionId,
            payload: payload,
            polish: config.polishEnabled,
            uploadError: uploadError
        ) { [weak self] in
            guard let self else { return false }
            return dictationAttempt == attempt && !Task.isCancelled
        }
        if case .retryable = outcome {} else { buffer?.clear() }
        handleUploadOutcome(outcome, payload: payload)
    }

    private func uploadRetainedAndDeliver(
        attempt: UInt64,
        payload: RetainedDictationPayload,
        waitSeconds: TimeInterval
    ) async {
        let outcome = await VoiceDictationWireClient.uploadRetained(
            payload: payload,
            format: capture.format,
            polish: config.polishEnabled,
            waitSeconds: waitSeconds
        ) { [weak self] in
            guard let self else { return false }
            return dictationAttempt == attempt && !Task.isCancelled
        }
        handleUploadOutcome(outcome, payload: payload)
    }

    private func handleUploadOutcome(_ outcome: RetainedUploadOutcome, payload: RetainedDictationPayload) {
        switch outcome {
        case .transcript(let text):
            releaseHostWatch()
            deliverTranscript(text, payload: payload)
        case .empty:
            releaseHostWatch()
            failDictation(String(localized: "No speech detected."), in: payload.target)
        case .retryable(let reason):
            holdRetryable(payload, reason: reason)
        case .failed(let message):
            releaseHostWatch()
            failDictation(message, in: payload.target)
        case .cancelled:
            break
        }
    }

    private func deliverTranscript(_ text: String, payload: RetainedDictationPayload) {
        retainedDictation = nil
        dictation = VoiceDictationState()
        if let draft = payload.draft {
            draft.write(joinVoiceTranscript(before: draft.text, spoken: text))
            payload.onDictated()
            payload.then()
        } else {
            payload.onQuickTranscript?(text)
            payload.then()
        }
        startNext()
    }

    private func holdRetryable(_ payload: RetainedDictationPayload, reason: String) {
        retainedDictation = payload
        releaseHostWatch()
        let pending = PendingRetryDictation(
            target: payload.target, bufferedBytes: payload.totalBytes,
            bufferedDurationMs: payload.durationMs, reason: reason)
        dictation = VoiceDictationState(
            phase: .retryPending(pending), target: payload.target,
            bufferedBytes: payload.totalBytes, bufferedDurationMs: payload.durationMs)
    }

    private func cleanupDictationRuntime(clearRetained: Bool) {
        capture.cancel()
        dictationConnectTask?.cancel()
        dictationConnectTask = nil
        dictationUploadChain?.cancel()
        dictationUploadChain = nil
        dictationUploadError = nil
        dictationFlushTask?.cancel()
        dictationFlushTask = nil
        dictationBuffer?.clear()
        dictationBuffer = nil
        dictatedDraft = nil
        onDictated = {}
        onQuickTranscript = nil
        if clearRetained { retainedDictation = nil }
        releaseHostWatch()
    }

    private func releaseHostWatch() {
        dictationHostWatch?.cancel()
        dictationHostWatch = nil
    }

    private func failDictation(_ message: String, opensSettings: Bool = false, in target: DictationTarget?) {
        dictation = VoiceDictationState(phase: .error(message, opensSettings: opensSettings), target: target)
        startNext()
    }

    private func startNext() {
        guard let next = nextDictation else { return }
        nextDictation = nil
        next()
    }
}

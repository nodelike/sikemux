import Foundation
import SikemuxCore
import UIKit

/// Single source of truth for unified voice on iOS: inline dictation, Live Voice Call, and Voice settings.
/// Runs zero timers or audio capture while idle.
@MainActor @Observable
final class VoiceStore {
    static let shared = VoiceStore()

    private(set) var config: VoiceConfigState
    var dictation = VoiceDictationState() {
        didSet { syncScreenAwake() }
    }
    var call: VoiceCallSessionState? {
        didSet { syncScreenAwake() }
    }
    var settingsShown = false

    let capture = AVAudioCaptureEngine()
    @ObservationIgnored private var appActive = true
    @ObservationIgnored private var screenAwake = false
    private var dictationFlushTask: Task<Void, Never>?
    private var dictationUploadChain: Task<Void, Never>?
    private var dictationUploadError: String?
    /// The draft the spoken words go into, and what follows once they are there.
    @ObservationIgnored private var dictatedDraft: ComposerDraft?
    @ObservationIgnored private var onDictated: () -> Void = {}
    /// Starts the composer whose mic was pressed while another one was listening.
    @ObservationIgnored private var nextDictation: (() -> Void)?

    private init() {
        config = VoiceConfigState.loadLocal()
        #if DEBUG
            applyShowcaseVoiceLaunchIfNeeded()
        #endif
    }

    func sync(from connection: Connection) {
        Task {
            guard let json = try? await connection.call(method: "voiceConfigGet", paramsJson: "{}"),
                let view = try? JSONDecoder().decode(VoiceConfigWire.self, from: Data(json.utf8))
            else { return }
            var next = config
            if let raw = view.dictationProvider { next.dictationProvider = DictationProvider.parse(raw) }
            if let raw = view.resolvedDictationProvider {
                next.resolvedDictationProvider = DictationProvider.parse(raw)
            }
            if let raw = view.speakingVoice { next.speakingVoice = VoiceTone.parse(raw) }
            if let agent = view.defaultAgent, !agent.isEmpty { next.defaultAgent = agent }
            if let polish = view.polishEnabled { next.polishEnabled = polish }
            if let cc = view.liveCaptions { next.liveCaptions = cc }
            if let save = view.saveCallsToChat { next.saveCallsToChat = save }
            next.syncedWithCore = true
            config = next
            next.saveLocal()
        }
    }

    func updateConfig(_ mutate: (inout VoiceConfigState) -> Void) {
        var next = config
        mutate(&next)
        config = next
        next.saveLocal()
        pushConfig(next)
    }

    private func pushConfig(_ cfg: VoiceConfigState) {
        let payload = VoiceConfigSetWire(
            dictationProvider: cfg.dictationProvider.normalized.rawValue,
            polishEnabled: cfg.polishEnabled,
            speakingVoice: cfg.speakingVoice.normalized.rawValue,
            defaultAgent: cfg.defaultAgent,
            liveCaptions: cfg.liveCaptions,
            saveCallsToChat: cfg.saveCallsToChat
        )
        guard let data = try? JSONEncoder().encode(payload),
            let json = String(data: data, encoding: .utf8)
        else { return }

        for device in Hub.shared.devices where device.access == .full {
            guard let connection = Hub.shared.live(device.core).connection, connection.isOpen() else { continue }
            Task {
                if let resp = try? await connection.call(method: "voiceConfigSet", paramsJson: json),
                    let view = try? JSONDecoder().decode(VoiceConfigWire.self, from: Data(resp.utf8))
                {
                    var updated = config
                    if let resolved = view.resolvedDictationProvider {
                        updated.resolvedDictationProvider = DictationProvider.parse(resolved)
                    }
                    updated.syncedWithCore = true
                    config = updated
                }
            }
        }
    }

    // MARK: - Inline Composer Dictation

    /// The dictation in `target`'s composer, if words are being spoken into it.
    func dictation(in target: DictationTarget) -> VoiceDictationState? {
        dictation.isActive && target.sameComposer(as: dictation.target) ? dictation : nil
    }

    /// Listens for the composer `target`, whose words land in `draft`. Another composer still listening first
    /// finishes into its own draft. `onDictated` runs once the words are in.
    func startDictation(_ target: DictationTarget, into draft: ComposerDraft, onDictated: @escaping () -> Void = {}) {
        if dictation.isActive {
            guard dictation(in: target) == nil else { return }
            nextDictation = { self.startDictation(target, into: draft, onDictated: onDictated) }
            finishDictation()
            return
        }
        if call != nil { endCall() }
        cancelDictation()

        guard let connection = Hub.shared.live(target.core).connection, connection.isOpen() else {
            failDictation(String(localized: "Host is offline. Dictation needs a live host."), in: target)
            return
        }

        dictatedDraft = draft
        self.onDictated = onDictated
        let started = Date()
        dictation = VoiceDictationState(phase: .recording, target: target, startedAt: started, rmsLevel: 0.15)
        Haptics.tap()

        Task {
            let params = VoiceDictationStartWire(
                project: target.project, agentId: target.agentId, sampleRateHz: capture.format.sampleRateHz,
                channels: capture.format.channels, encoding: capture.format.encoding, polish: config.polishEnabled
            )
            let paramsJson = (try? String(data: JSONEncoder().encode(params), encoding: .utf8)) ?? "{}"
            let sessionId: String
            do {
                let raw = try await connection.call(method: "voiceDictationStart", paramsJson: paramsJson)
                let decoded = try JSONDecoder().decode(VoiceDictationSessionWire.self, from: Data(raw.utf8))
                sessionId = decoded.sessionId
            } catch {
                let msg = VoiceWireError.format(
                    error, fallback: String(localized: "Could not start voice dictation on this host."))
                if dictation.startedAt == started { failDictation(msg, in: target) }
                return
            }

            guard dictation.phase == .recording, dictation.startedAt == started else {
                _ = try? await connection.call(
                    method: "voiceDictationStop",
                    paramsJson: #"{"sessionId":"\#(sessionId)","cancel":true}"#
                )
                return
            }
            dictation.sessionId = sessionId
            dictationUploadError = nil

            do {
                try await capture.start(mode: .spokenAudio) { event in
                    self.handleDictationEvent(event, core: target.core, sessionId: sessionId)
                }
            } catch {
                _ = try? await connection.call(
                    method: "voiceDictationStop",
                    paramsJson: #"{"sessionId":"\#(sessionId)","cancel":true}"#
                )
                let problem = error as? VoiceCaptureProblem
                let msg = problem?.message ?? error.localizedDescription
                if dictation.startedAt == started {
                    failDictation(msg, opensSettings: problem?.opensSettings ?? false, in: target)
                }
            }
        }
    }

    private func handleDictationEvent(_ event: VoiceCaptureEvent, core: String, sessionId: String) {
        guard dictation.phase == .recording || dictation.phase == .polishing, dictation.sessionId == sessionId else {
            return
        }
        switch event {
        case .chunk(let chunk):
            dictation.rmsLevel = chunk.rmsLevel
            guard let connection = Hub.shared.live(core).connection, connection.isOpen() else { return }
            let params = VoiceDictationAudioWire(
                sessionId: sessionId, audioBase64: chunk.data.base64EncodedString(), sequence: chunk.sequence,
                isFinal: false
            )
            guard let data = try? JSONEncoder().encode(params),
                let json = String(data: data, encoding: .utf8)
            else { return }
            let previous = dictationUploadChain
            dictationUploadChain = Task {
                await previous?.value
                guard !Task.isCancelled else { return }
                do {
                    let resp = try await connection.call(method: "voiceDictationAudio", paramsJson: json)
                    if let ack = try? JSONDecoder().decode(VoiceDictationChunkWire.self, from: Data(resp.utf8)),
                        let partial = ack.partialText?.trimmingCharacters(in: .whitespacesAndNewlines),
                        !partial.isEmpty,
                        dictation.sessionId == sessionId
                    {
                        dictation.partialText = partial
                    }
                } catch {
                    if dictation.sessionId == sessionId, dictationUploadError == nil {
                        dictationUploadError = VoiceWireError.format(
                            error, fallback: String(localized: "Could not stream audio to host."))
                    }
                }
            }
        case .level(let rms):
            dictation.rmsLevel = rms
        case .ended(let problem):
            if let problem {
                failDictation(problem.message, opensSettings: problem.opensSettings, in: dictation.target)
            }
        }
    }

    func cancelDictation() {
        capture.cancel()
        dictationUploadChain?.cancel()
        dictationUploadChain = nil
        dictationUploadError = nil
        dictationFlushTask?.cancel()
        nextDictation = nil
        dictatedDraft = nil
        onDictated = {}
        let oldCore = dictation.target?.core
        let oldSession = dictation.sessionId
        dictation = VoiceDictationState()
        if let oldCore, let oldSession, let connection = Hub.shared.live(oldCore).connection, connection.isOpen() {
            Task {
                _ = try? await connection.call(
                    method: "voiceDictationStop", paramsJson: #"{"sessionId":"\#(oldSession)","cancel":true}"#)
            }
        }
    }

    func dismissDictationError() {
        if case .error = dictation.phase { dictation = VoiceDictationState() }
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

    /// Finishes the dictation if it is `target`'s, as when its screen is left: what was said stays in the draft.
    func finishDictation(in target: DictationTarget) {
        if dictation(in: target) != nil { finishDictation() }
    }

    /// Stops listening and puts the words after the draft's own, then does `then`. Silence only shows a notice.
    func finishDictation(then: @escaping @MainActor () -> Void = {}) {
        guard dictation.phase == .recording, let target = dictation.target, let draft = dictatedDraft else { return }
        guard let sessionId = dictation.sessionId else {
            // Nothing was heard before the host opened the session.
            let next = nextDictation
            cancelDictation()
            next?()
            return
        }
        let onDictated = onDictated
        dictatedDraft = nil
        self.onDictated = {}
        capture.stop()
        dictation.phase = .polishing
        Haptics.select()

        dictationFlushTask = Task {
            // Drain any trailing audio chunk already queued on the main queue before removeTap returned.
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                DispatchQueue.main.async { continuation.resume() }
            }
            let pendingUploads = dictationUploadChain
            dictationUploadChain = nil
            await pendingUploads?.value
            let uploadError = dictationUploadError
            dictationUploadError = nil
            guard !Task.isCancelled else { return }
            guard let connection = Hub.shared.live(target.core).connection, connection.isOpen() else {
                failDictation(String(localized: "Host disconnected before dictation finished."), in: target)
                return
            }
            let params = VoiceDictationStopWire(
                sessionId: sessionId, cancel: false, polish: config.polishEnabled,
                draftContext: draft.text.isEmpty ? nil : draft.text
            )
            let paramsJson = (try? String(data: JSONEncoder().encode(params), encoding: .utf8)) ?? "{}"
            do {
                let raw = try await connection.call(method: "voiceDictationStop", paramsJson: paramsJson)
                let result = try JSONDecoder().decode(VoiceDictationResultWire.self, from: Data(raw.utf8))
                guard !Task.isCancelled else { return }
                let text = result.bestText
                if !text.isEmpty {
                    dictation = VoiceDictationState()
                    draft.write(joinVoiceTranscript(before: draft.text, spoken: text))
                    onDictated()
                    then()
                    startNext()
                } else {
                    failDictation(uploadError ?? String(localized: "No speech detected."), in: target)
                }
            } catch {
                guard !Task.isCancelled else { return }
                let msg = VoiceWireError.format(
                    error, fallback: String(localized: "Voice dictation failed on the host."))
                failDictation(msg, in: target)
            }
        }
    }

    func setAppActive(_ active: Bool) {
        appActive = active
        syncScreenAwake()
    }

    func handleBackground() {
        appActive = false
        if dictation.isActive { cancelDictation() }
        syncScreenAwake()
    }

    private func syncScreenAwake() {
        let awake = appActive && (dictation.phase == .recording || call != nil)
        guard awake != screenAwake else { return }
        screenAwake = awake
        UIApplication.shared.isIdleTimerDisabled = awake
    }
}

import Foundation
import SikemuxCore

/// Single source of truth for unified voice on iOS: inline dictation, Live Voice Call, and Voice settings.
/// Runs zero timers or audio capture while idle.
@MainActor @Observable
final class VoiceStore {
    static let shared = VoiceStore()

    private(set) var config: VoiceConfigState
    var dictation = VoiceDictationState()
    var call: VoiceCallSessionState?
    var settingsShown = false

    private let capture = AVAudioCaptureEngine()
    private var dictationFlushTask: Task<Void, Never>?
    private var dictationUploadChain: Task<Void, Never>?
    private var dictationUploadError: String?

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

    func startDictation(core: String, agentId: String, project: String?) {
        if call != nil { endCall() }
        cancelDictation()

        guard let connection = Hub.shared.live(core).connection, connection.isOpen() else {
            dictation = VoiceDictationState(
                phase: .error(String(localized: "Host is offline. Dictation needs a live host."), opensSettings: false),
                core: core, agentId: agentId
            )
            return
        }

        dictation = VoiceDictationState(
            phase: .recording, core: core, agentId: agentId, sessionId: nil, startedAt: Date(), partialText: "",
            rmsLevel: 0.15
        )
        Haptics.tap()

        Task {
            let params = VoiceDictationStartWire(
                project: project, agentId: agentId, sampleRateHz: capture.format.sampleRateHz,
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
                dictation = VoiceDictationState(
                    phase: .error(msg, opensSettings: false),
                    core: core, agentId: agentId
                )
                return
            }

            guard dictation.phase == .recording, dictation.core == core else {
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
                    self.handleDictationEvent(event, core: core, sessionId: sessionId)
                }
            } catch {
                _ = try? await connection.call(
                    method: "voiceDictationStop",
                    paramsJson: #"{"sessionId":"\#(sessionId)","cancel":true}"#
                )
                let problem = error as? VoiceCaptureProblem
                let msg = problem?.message ?? error.localizedDescription
                dictation = VoiceDictationState(
                    phase: .error(msg, opensSettings: problem?.opensSettings ?? false), core: core, agentId: agentId
                )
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
                dictation = VoiceDictationState(
                    phase: .error(problem.message, opensSettings: problem.opensSettings), core: core,
                    agentId: dictation.agentId
                )
            }
        }
    }

    func cancelDictation() {
        capture.cancel()
        dictationUploadChain?.cancel()
        dictationUploadChain = nil
        dictationUploadError = nil
        dictationFlushTask?.cancel()
        let oldCore = dictation.core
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

    func finishDictation(
        draftContext: String,
        onTranscript: @escaping @MainActor (String) -> Void
    ) {
        guard dictation.phase == .recording, let core = dictation.core else { return }
        let agentId = dictation.agentId
        let sessionId = dictation.sessionId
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
            guard let sessionId, let connection = Hub.shared.live(core).connection, connection.isOpen() else {
                dictation = VoiceDictationState(
                    phase: .error(
                        String(localized: "Host disconnected before dictation finished."), opensSettings: false
                    ),
                    core: core, agentId: agentId
                )
                return
            }
            let params = VoiceDictationStopWire(
                sessionId: sessionId, cancel: false, polish: config.polishEnabled,
                draftContext: draftContext.isEmpty ? nil : draftContext
            )
            let paramsJson = (try? String(data: JSONEncoder().encode(params), encoding: .utf8)) ?? "{}"
            do {
                let raw = try await connection.call(method: "voiceDictationStop", paramsJson: paramsJson)
                let result = try JSONDecoder().decode(VoiceDictationResultWire.self, from: Data(raw.utf8))
                let text = result.bestText
                if !text.isEmpty {
                    dictation = VoiceDictationState()
                    onTranscript(text)
                } else if let uploadError {
                    dictation = VoiceDictationState(
                        phase: .error(uploadError, opensSettings: false), core: core, agentId: agentId
                    )
                } else {
                    dictation = VoiceDictationState(
                        phase: .error(String(localized: "No speech detected."), opensSettings: false),
                        core: core, agentId: agentId
                    )
                }
            } catch {
                let msg = VoiceWireError.format(
                    error, fallback: String(localized: "Voice dictation failed on the host."))
                dictation = VoiceDictationState(
                    phase: .error(msg, opensSettings: false), core: core, agentId: agentId
                )
            }
        }
    }

    // MARK: - Live Voice Call (Duet)

    func isLive(core: String, agentId: String) -> Bool {
        guard let call else { return false }
        return call.core == core && call.agentId == agentId
    }

    func startCall(core: String, agentId: String, agentName: String, project: String?) {
        if dictation.isActive { cancelDictation() }
        if let existing = call {
            if existing.core == core && existing.agentId == agentId {
                call?.minimized = false
                return
            }
            endCall()
        }

        let name = agentName.isEmpty ? config.defaultAgent : agentName
        Haptics.tap()
        let placeholderSession = "local-\(UUID().uuidString.prefix(8))"
        call = VoiceCallSessionState(
            sessionId: placeholderSession, core: core, agentId: agentId, agentName: name, phase: .listening,
            muted: false, captionsOn: config.liveCaptions, minimized: false, startedAt: Date(), statusText: nil,
            captionPrev: nil, captionNow: nil, speakerNow: nil, rmsLevel: 0.2, notice: nil
        )

        Task {
            if let connection = Hub.shared.live(core).connection, connection.isOpen() {
                let params = VoiceDuetStartWire(
                    project: project, agentId: agentId, agentName: name, sampleRateHz: capture.format.sampleRateHz
                )
                let paramsJson = (try? String(data: JSONEncoder().encode(params), encoding: .utf8)) ?? "{}"
                if let raw = try? await connection.call(method: "voiceDuetStart", paramsJson: paramsJson),
                    let session = try? JSONDecoder().decode(VoiceDuetSessionWire.self, from: Data(raw.utf8))
                {
                    if call?.sessionId == placeholderSession {
                        call?.sessionId = session.sessionId
                    }
                } else if call?.sessionId == placeholderSession {
                    call?.notice = String(localized: "Host does not support live calls yet.")
                }
            } else {
                call?.notice = String(localized: "Host is offline.")
            }

            do {
                try await capture.start(mode: .voiceChat) { event in
                    self.handleCallEvent(event)
                }
            } catch {
                if call != nil {
                    call?.muted = true
                    call?.phase = .muted
                    call?.notice = (error as? VoiceCaptureProblem)?.message ?? error.localizedDescription
                }
            }
        }
    }

    private func handleCallEvent(_ event: VoiceCaptureEvent) {
        guard var active = call else { return }
        switch event {
        case .chunk(let chunk):
            guard !active.muted else { return }
            active.rmsLevel = chunk.rmsLevel
            if active.phase == .speaking && chunk.rmsLevel > 0.35 {
                active.phase = .bargeIn
                active.statusText = nil
            }
            call = active
        case .level(let rms):
            guard !active.muted else { return }
            active.rmsLevel = rms
            call = active
        case .ended(let problem):
            if let problem {
                active.muted = true
                active.phase = .muted
                active.notice = problem.message
                call = active
            }
        }
    }

    func toggleMute() {
        guard var active = call else { return }
        Haptics.select()
        active.muted.toggle()
        active.phase = active.muted ? .muted : .listening
        active.rmsLevel = active.muted ? 0 : 0.18
        call = active
        if active.muted {
            capture.stop()
        } else {
            Task { [weak self] in
                guard let self else { return }
                try? await self.capture.start(mode: .voiceChat) { [weak self] event in self?.handleCallEvent(event) }
            }
        }
        syncCallState(active)
    }

    func toggleCaptions() {
        guard var active = call else { return }
        Haptics.select()
        active.captionsOn.toggle()
        call = active
    }

    func bargeIn() {
        guard var active = call else { return }
        Haptics.tap()
        if active.muted {
            toggleMute()
            return
        }
        active.phase = active.phase == .speaking || active.phase == .thinking ? .bargeIn : .listening
        active.statusText = nil
        call = active
        syncCallState(active)
    }

    func minimizeCall() {
        guard call != nil else { return }
        Haptics.select()
        call?.minimized = true
    }

    func restoreCall() {
        guard call != nil else { return }
        Haptics.select()
        call?.minimized = false
    }

    func endCall() {
        capture.stop()
        guard let active = call else { return }
        Haptics.select()
        call = nil
        guard !active.sessionId.hasPrefix("local-"),
            let connection = Hub.shared.live(active.core).connection, connection.isOpen()
        else { return }
        Task {
            _ = try? await connection.call(
                method: "voiceDuetStop",
                paramsJson: #"{"sessionId":"\#(active.sessionId)","reason":"ended_by_user"}"#
            )
        }
    }

    func handleBackground() {
        if dictation.isActive { cancelDictation() }
    }

    private func syncCallState(_ active: VoiceCallSessionState) {
        guard !active.sessionId.hasPrefix("local-"),
            let connection = Hub.shared.live(active.core).connection, connection.isOpen()
        else { return }
        let payload = VoiceDuetUpdateWire(
            sessionId: active.sessionId, phase: active.phase.normalized.rawValue, muted: active.muted)
        guard let data = try? JSONEncoder().encode(payload), let json = String(data: data, encoding: .utf8) else {
            return
        }
        Task { _ = try? await connection.call(method: "voiceDuetUpdate", paramsJson: json) }
    }
}

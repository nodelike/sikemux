import Foundation
import SikemuxCore

extension VoiceStore {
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
            var sessionId = placeholderSession
            if let connection = Hub.shared.live(core).connection, connection.isOpen() {
                let params = VoiceDuetStartWire(
                    project: project, agentId: agentId, agentName: name, sampleRateHz: capture.format.sampleRateHz
                )
                let paramsJson = (try? String(data: JSONEncoder().encode(params), encoding: .utf8)) ?? "{}"
                if let raw = try? await connection.call(method: "voiceDuetStart", paramsJson: paramsJson),
                    let session = try? JSONDecoder().decode(VoiceDuetSessionWire.self, from: Data(raw.utf8))
                {
                    guard call?.sessionId == placeholderSession else {
                        stopRemoteCall(core: core, sessionId: session.sessionId)
                        return
                    }
                    sessionId = session.sessionId
                    call?.sessionId = sessionId
                } else if call?.sessionId == placeholderSession {
                    call?.notice = String(localized: "Host does not support live calls yet.")
                }
            } else if call?.sessionId == placeholderSession {
                call?.notice = String(localized: "Host is offline.")
            }

            // Ended while the host was answering: the microphone may already be a dictation's.
            guard let current = call, current.sessionId == sessionId, !current.muted else { return }
            do {
                try await capture.start(mode: .voiceChat) { event in
                    self.handleCallEvent(event)
                }
            } catch {
                if call?.sessionId == sessionId {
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
                guard let self, let current = call, current.sessionId == active.sessionId, !current.muted else {
                    return
                }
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
        if !active.sessionId.hasPrefix("local-") {
            stopRemoteCall(core: active.core, sessionId: active.sessionId)
        }
    }

    private func stopRemoteCall(core: String, sessionId: String) {
        guard let connection = Hub.shared.live(core).connection, connection.isOpen() else { return }
        Task {
            _ = try? await connection.call(
                method: "voiceDuetStop",
                paramsJson: #"{"sessionId":"\#(sessionId)","reason":"ended_by_user"}"#
            )
        }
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

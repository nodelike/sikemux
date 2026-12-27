import Foundation
import SikemuxCore
import UIKit

/// Single source of truth for unified voice on iOS: inline dictation, quick dictation,
/// Live Voice Call, and Voice settings. Runs zero timers or audio capture while idle.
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

    // Dictation runtime state used by `VoiceStore+Dictation.swift`.
    @ObservationIgnored var dictationAttempt: UInt64 = 0
    @ObservationIgnored var dictationConnectTask: Task<Void, Never>?
    @ObservationIgnored var dictationFlushTask: Task<Void, Never>?
    @ObservationIgnored var dictationUploadChain: Task<Void, Never>?
    @ObservationIgnored var dictationUploadError: String?
    @ObservationIgnored var dictationBuffer: BufferedVoiceAudio?
    @ObservationIgnored var dictationHostWatch: HostWatch?
    @ObservationIgnored var retainedDictation: RetainedDictationPayload?
    @ObservationIgnored var dictatedDraft: ComposerDraft?
    @ObservationIgnored var onDictated: () -> Void = {}
    @ObservationIgnored var onQuickTranscript: (@MainActor (String) -> Void)?
    @ObservationIgnored var nextDictation: (() -> Void)?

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

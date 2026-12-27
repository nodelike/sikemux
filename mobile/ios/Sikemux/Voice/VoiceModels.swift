import Foundation

extension VoiceCallPhase {
    var normalized: VoiceCallPhase {
        switch self {
        case .listening, .thinking, .speaking, .bargeIn, .muted: self
        case .unknown: .listening
        }
    }

    var label: String {
        switch normalized {
        case .listening, .unknown: String(localized: "Listening")
        case .thinking: String(localized: "Thinking")
        case .speaking: String(localized: "Speaking")
        case .bargeIn: String(localized: "Go ahead, I stopped")
        case .muted: String(localized: "Muted")
        }
    }

    static func parse(_ raw: String?) -> VoiceCallPhase {
        guard let raw, let parsed = VoiceCallPhase(rawValue: raw) else { return .listening }
        return parsed.normalized
    }
}

extension DictationProvider: Identifiable {
    static let choices: [DictationProvider] = [
        .auto, .managedEdge, .elevenLabsScribe, .deepgramNova3, .localParakeet,
    ]

    var id: String { rawValue }

    var normalized: DictationProvider {
        switch self {
        case .auto, .managedEdge, .elevenLabsScribe, .deepgramNova3, .localParakeet: self
        case .unknown: .auto
        }
    }

    var label: String {
        switch normalized {
        case .auto, .unknown: String(localized: "Auto (best available)")
        case .managedEdge: String(localized: "Managed Edge")
        case .elevenLabsScribe: String(localized: "ElevenLabs Scribe")
        case .deepgramNova3: String(localized: "Deepgram Nova 3")
        case .localParakeet: String(localized: "Local Parakeet")
        }
    }

    static func parse(_ raw: String?) -> DictationProvider {
        guard let raw, let parsed = DictationProvider(rawValue: raw) else { return .auto }
        return parsed.normalized
    }
}

extension VoiceTone: Identifiable {
    static let choices: [VoiceTone] = [.calm, .bright, .warm]

    var id: String { rawValue }

    var normalized: VoiceTone {
        switch self {
        case .calm, .bright, .warm: self
        case .unknown: .calm
        }
    }

    var label: String {
        switch normalized {
        case .calm, .unknown: String(localized: "Calm")
        case .bright: String(localized: "Bright")
        case .warm: String(localized: "Warm")
        }
    }

    static func parse(_ raw: String?) -> VoiceTone {
        guard let raw, let parsed = VoiceTone(rawValue: raw) else { return .calm }
        return parsed.normalized
    }
}

/// Local + Core-synced Voice settings state. Decodes defensively so older cores never break.
struct VoiceConfigState: Equatable, Sendable {
    var dictationProvider: DictationProvider = .auto
    var resolvedDictationProvider: DictationProvider = .auto
    var speakingVoice: VoiceTone = .calm
    var defaultAgent: String = "@Chief"
    var polishEnabled: Bool = true
    var liveCaptions: Bool = true
    var saveCallsToChat: Bool = true
    var syncedWithCore: Bool = false

    static func loadLocal() -> VoiceConfigState {
        let d = UserDefaults.standard
        return VoiceConfigState(
            dictationProvider: DictationProvider.parse(d.string(forKey: Keys.provider)),
            resolvedDictationProvider: DictationProvider.parse(d.string(forKey: Keys.provider)),
            speakingVoice: VoiceTone.parse(d.string(forKey: Keys.tone)),
            defaultAgent: d.string(forKey: Keys.defaultAgent) ?? "@Chief",
            polishEnabled: d.object(forKey: Keys.polish) as? Bool ?? true,
            liveCaptions: d.object(forKey: Keys.captions) as? Bool ?? true,
            saveCallsToChat: d.object(forKey: Keys.saveCalls) as? Bool ?? true,
            syncedWithCore: false
        )
    }

    func saveLocal() {
        let d = UserDefaults.standard
        d.set(dictationProvider.normalized.rawValue, forKey: Keys.provider)
        d.set(speakingVoice.normalized.rawValue, forKey: Keys.tone)
        d.set(defaultAgent, forKey: Keys.defaultAgent)
        d.set(polishEnabled, forKey: Keys.polish)
        d.set(liveCaptions, forKey: Keys.captions)
        d.set(saveCallsToChat, forKey: Keys.saveCalls)
    }

    private enum Keys {
        static let provider = "sikemux.voice.provider"
        static let tone = "sikemux.voice.tone"
        static let defaultAgent = "sikemux.voice.defaultAgent"
        static let polish = "sikemux.voice.polish"
        static let captions = "sikemux.voice.captions"
        static let saveCalls = "sikemux.voice.saveCalls"
    }
}

/// The composer that spoken words belong to, and what the host is told so it knows the names they may hold.
struct DictationTarget: Equatable, Sendable {
    let core: String
    let composer: String
    var agentId: String?
    var project: String?

    func sameComposer(as other: DictationTarget?) -> Bool {
        core == other?.core && composer == other?.composer
    }

    static func chat(core: String, agentId: String) -> DictationTarget {
        DictationTarget(core: core, composer: "chat:\(agentId)", agentId: agentId)
    }

    static func newChat(core: String, project: String?) -> DictationTarget {
        DictationTarget(core: core, composer: "new", project: project)
    }

    static func artifact(core: String, id: String, agentId: String?) -> DictationTarget {
        DictationTarget(core: core, composer: "artifact:\(id)", agentId: agentId)
    }

    static func ask(core: String, callId: String, agentId: String) -> DictationTarget {
        DictationTarget(core: core, composer: "ask:\(callId)", agentId: agentId.isEmpty ? nil : agentId)
    }

    static func quick(core: String, project: String?, agentId: String?) -> DictationTarget {
        DictationTarget(
            core: core,
            composer: "quick:\(project ?? agentId ?? "default")",
            agentId: agentId,
            project: project
        )
    }

    var isQuick: Bool { composer.hasPrefix("quick:") }
}

/// Inline or quick dictation session state.
struct VoiceDictationState: Equatable, Sendable {
    enum Phase: Equatable, Sendable {
        case idle
        case recording
        case polishing
        case retryPending(PendingRetryDictation)
        case error(String, opensSettings: Bool)
    }

    var phase: Phase = .idle
    var target: DictationTarget?
    var sessionId: String?
    var startedAt: Date?
    var partialText: String = ""
    var rmsLevel: Float = 0
    var connectingHost: Bool = false
    var bufferedBytes: Int = 0
    var bufferedDurationMs: Int = 0
    var bufferTruncated: Bool = false

    var isActive: Bool {
        switch phase {
        case .recording, .polishing: true
        case .idle, .retryPending, .error: false
        }
    }

    var retryPending: PendingRetryDictation? {
        if case .retryPending(let pending) = phase { return pending }
        return nil
    }

    var elapsedMs: Int {
        guard let startedAt else { return 0 }
        return max(0, Int(Date().timeIntervalSince(startedAt) * 1000))
    }
}

/// Active Live Voice Call state mirrored between the Live Call sheet, minimized bar, and agent rows.
struct VoiceCallSessionState: Equatable, Sendable {
    var sessionId: String
    var core: String
    var agentId: String
    var agentName: String
    var phase: VoiceCallPhase
    var muted: Bool
    var captionsOn: Bool
    var minimized: Bool
    var startedAt: Date
    var statusText: String?
    var captionPrev: String?
    var captionNow: String?
    var speakerNow: String?
    var rmsLevel: Float
    var notice: String?

    var displayAgentName: String {
        agentName.hasPrefix("@") ? agentName : "@\(agentName)"
    }

    var elapsedMs: Int {
        max(0, Int(Date().timeIntervalSince(startedAt) * 1000))
    }
}

/// Formats elapsed milliseconds as `M:SS` (e.g. `0:14`, `2:05`).
func formatVoiceElapsed(_ ms: Int) -> String {
    let totalSecs = max(0, ms / 1000)
    let mins = totalSecs / 60
    let secs = totalSecs % 60
    return String(format: "%d:%02d", mins, secs)
}

/// Joins spoken dictation onto existing composer text cleanly.
func joinVoiceTranscript(before: String, spoken: String) -> String {
    let clean = spoken.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !clean.isEmpty else { return before }
    if before.isEmpty || before.last?.isWhitespace == true {
        return before + clean
    }
    return before + " " + clean
}

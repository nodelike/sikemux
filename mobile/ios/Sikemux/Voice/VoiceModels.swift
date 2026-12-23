import Foundation

/// Live voice call phase mirrored across Mac, iOS, and Android.
enum VoiceCallPhase: String, Codable, CaseIterable, Sendable {
    case listening
    case thinking
    case speaking
    case bargeIn = "barge_in"
    case muted

    var label: String {
        switch self {
        case .listening: String(localized: "Listening")
        case .thinking: String(localized: "Thinking")
        case .speaking: String(localized: "Speaking")
        case .bargeIn: String(localized: "Go ahead, I stopped")
        case .muted: String(localized: "Muted")
        }
    }

    static func parse(_ raw: String?) -> VoiceCallPhase {
        guard let raw else { return .listening }
        return VoiceCallPhase(rawValue: raw) ?? .listening
    }
}

/// Unified dictation provider choice synced with Core `voiceConfigGet` / `voiceConfigSet`.
enum VoiceDictationProvider: String, Codable, CaseIterable, Sendable, Identifiable {
    case auto
    case managedEdge = "managed_edge"
    case elevenlabsScribe = "elevenlabs_scribe"
    case deepgramNova3 = "deepgram_nova3"
    case localParakeet = "local_parakeet"

    var id: String { rawValue }

    var label: String {
        switch self {
        case .auto: String(localized: "Auto (best available)")
        case .managedEdge: String(localized: "Managed Edge")
        case .elevenlabsScribe: String(localized: "ElevenLabs Scribe")
        case .deepgramNova3: String(localized: "Deepgram Nova 3")
        case .localParakeet: String(localized: "Local Parakeet")
        }
    }

    static func parse(_ raw: String?) -> VoiceDictationProvider {
        guard let raw else { return .auto }
        return VoiceDictationProvider(rawValue: raw) ?? .auto
    }
}

/// Speaking voice tone used for Live Voice Call replies.
enum VoiceTone: String, Codable, CaseIterable, Sendable, Identifiable {
    case calm
    case bright
    case warm

    var id: String { rawValue }

    var label: String {
        switch self {
        case .calm: String(localized: "Calm")
        case .bright: String(localized: "Bright")
        case .warm: String(localized: "Warm")
        }
    }

    static func parse(_ raw: String?) -> VoiceTone {
        guard let raw else { return .calm }
        return VoiceTone(rawValue: raw) ?? .calm
    }
}

/// Local + Core-synced Voice settings state. Decodes defensively so older cores never break.
struct VoiceConfigState: Equatable, Sendable {
    var dictationProvider: VoiceDictationProvider = .auto
    var resolvedDictationProvider: VoiceDictationProvider = .auto
    var speakingVoice: VoiceTone = .calm
    var defaultAgent: String = "@Chief"
    var polishEnabled: Bool = true
    var liveCaptions: Bool = true
    var saveCallsToChat: Bool = true
    var syncedWithCore: Bool = false

    static func loadLocal() -> VoiceConfigState {
        let d = UserDefaults.standard
        return VoiceConfigState(
            dictationProvider: VoiceDictationProvider.parse(d.string(forKey: Keys.provider)),
            resolvedDictationProvider: VoiceDictationProvider.parse(d.string(forKey: Keys.provider)),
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
        d.set(dictationProvider.rawValue, forKey: Keys.provider)
        d.set(speakingVoice.rawValue, forKey: Keys.tone)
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

/// Inline dictation session state shown inside the chat composer.
struct VoiceDictationState: Equatable, Sendable {
    enum Phase: Equatable, Sendable {
        case idle
        case recording
        case polishing
        case error(String, opensSettings: Bool)
    }

    var phase: Phase = .idle
    var core: String?
    var agentId: String?
    var sessionId: String?
    var startedAt: Date?
    var partialText: String = ""
    var rmsLevel: Float = 0

    var isActive: Bool {
        switch phase {
        case .recording, .polishing: true
        case .idle, .error: false
        }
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

import Foundation

#if DEBUG
    import SikemuxCore
#endif

enum VoiceAudioLevel {
    private static let minRmsFloor: Float = 1e-6
    private static let minDb: Float = -52
    private static let maxDb: Float = -8

    static func fromRms(_ rms: Float) -> Float {
        guard rms > minRmsFloor else { return 0 }
        let db = 20 * log10f(rms)
        return min(1, max(0, (db - minDb) / (maxDb - minDb)))
    }
}

// MARK: - Defensive Wire Models

struct VoiceConfigWire: Decodable {
    let dictationProvider: String?
    let resolvedDictationProvider: String?
    let speakingVoice: String?
    let defaultAgent: String?
    let polishEnabled: Bool?
    let liveCaptions: Bool?
    let saveCallsToChat: Bool?
}

struct VoiceConfigSetWire: Encodable {
    let dictationProvider: String
    let polishEnabled: Bool
    let speakingVoice: String
    let defaultAgent: String
    let liveCaptions: Bool
    let saveCallsToChat: Bool
}

struct VoiceDictationStartWire: Encodable {
    let project: String?
    let agentId: String?
    let sampleRateHz: Int
    let channels: Int
    let encoding: String
    let polish: Bool
}

struct VoiceDictationSessionWire: Decodable {
    let sessionId: String
}

struct VoiceDictationAudioWire: Encodable {
    let sessionId: String
    let audioBase64: String
    let sequence: UInt64
    let isFinal: Bool
}

struct VoiceDictationChunkWire: Decodable {
    let partialText: String?
}

struct VoiceDictationStopWire: Encodable {
    let sessionId: String
    let cancel: Bool
    let polish: Bool
    let draftContext: String?
}

struct VoiceDictationResultWire: Decodable {
    let rawText: String?
    let polishedText: String?

    var bestText: String {
        let polished = polishedText?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !polished.isEmpty { return polished }
        return rawText?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    }
}

enum VoiceWireError {
    static func isUnsupportedRpc(_ error: Error) -> Bool {
        let msg = error.localizedDescription.lowercased()
        return msg.contains("unknown method")
            || msg.contains("not found")
            || msg.contains("unsupported")
            || msg.contains("unimplemented")
    }

    static func format(_ error: Error, detail: String? = nil, fallback: String) -> String {
        if isUnsupportedRpc(error) {
            return String(localized: "Update your host to use unified dictation.")
        }
        let detail = (detail ?? error.localizedDescription).trimmingCharacters(in: .whitespacesAndNewlines)
        return detail.isEmpty ? fallback : detail
    }
}

struct VoiceDuetStartWire: Encodable {
    let project: String?
    let agentId: String
    let agentName: String
    let sampleRateHz: Int
}

struct VoiceDuetSessionWire: Decodable {
    let sessionId: String
}

struct VoiceDuetUpdateWire: Encodable {
    let sessionId: String
    let phase: String
    let muted: Bool
}

#if DEBUG
    @MainActor
    extension VoiceStore {
        func applyShowcaseVoiceLaunchIfNeeded() {
            guard let mode = Self.showcaseMode else { return }
            let core = Showcase.current?.paired.first?.core ?? "showcase"
            let chiefAgent = "chat-team"
            switch mode {
            case "call":
                call = VoiceCallSessionState(
                    sessionId: "showcase-call", core: core, agentId: chiefAgent, agentName: "@Chief",
                    phase: .speaking, muted: false, captionsOn: true, minimized: false,
                    startedAt: Date().addingTimeInterval(-42), statusText: "checking PR #389",
                    captionPrev: "Walk me through what failed on the mobile voice build.",
                    captionNow:
                        "The iOS audio tap looks clean. Android had one detekt rule on file length, fixed now.",
                    speakerNow: "@Chief", rmsLevel: 0.65, notice: nil
                )
            case "mini":
                call = VoiceCallSessionState(
                    sessionId: "showcase-call", core: core, agentId: chiefAgent, agentName: "@Chief",
                    phase: .listening, muted: false, captionsOn: true, minimized: true,
                    startedAt: Date().addingTimeInterval(-85), statusText: "checking PR #389",
                    captionPrev: nil, captionNow: nil, speakerNow: nil, rmsLevel: 0.35, notice: nil
                )
            case "dictation":
                dictation = VoiceDictationState(
                    phase: .recording, target: showcaseComposer(core), sessionId: "showcase-dict",
                    startedAt: Date().addingTimeInterval(-6),
                    partialText: "Check PR #389 and ping @Suzi when the mobile checks turn green",
                    rmsLevel: 0.55
                )
            case "settings":
                settingsShown = true
            default:
                break
            }
        }

        static let showcaseWords =
            "Ask someone to look at why refunds are slow since Tuesday, and write up what they find before standup."

        static var showcaseMode: String? {
            let args = ProcessInfo.processInfo.arguments
            guard let index = args.firstIndex(of: "-SikemuxShowcaseVoice"), index + 1 < args.count else { return nil }
            return args[index + 1]
        }

        /// Quick dictation as it would stand mid-sentence, since the showcase has no microphone and no host.
        func stageShowcaseQuickDictation(_ target: DictationTarget) -> Bool {
            guard Showcase.current != nil else { return false }
            var state = VoiceDictationState(
                phase: .recording, target: target, startedAt: Date().addingTimeInterval(-12), rmsLevel: 0.55)
            switch Self.showcaseMode {
            case "quick-connecting":
                state.connectingHost = true
                state.startedAt = Date().addingTimeInterval(-4)
            case "quick-retry":
                state.phase = .retryPending(
                    PendingRetryDictation(
                        target: target, bufferedBytes: 1_344_000, bufferedDurationMs: 42_000, reason: ""))
            default:
                state.partialText =
                    "Ask someone to look at why refunds are slow since Tuesday, and write up what they find before"
            }
            dictation = state
            return true
        }

        /// The composer of the screen the showcase opens on.
        private func showcaseComposer(_ core: String) -> DictationTarget {
            switch Showcase.opening.flatMap(Route.init(url:)) {
            case .chat(let core, let agent): .chat(core: core, agentId: agent)
            case .artifact(let core, let id, _): .artifact(core: core, id: id, agentId: nil)
            case .call(let core, let call): .ask(core: core, callId: call, agentId: "")
            default: .newChat(core: core, project: nil)
            }
        }
    }
#endif

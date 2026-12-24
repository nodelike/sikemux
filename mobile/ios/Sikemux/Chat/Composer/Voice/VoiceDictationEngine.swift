import Foundation

/// Audio stream format negotiated with the Sikemux core unified voice engine.
struct VoiceAudioFormat: Sendable, Equatable {
    let sampleRateHz: Int
    let channels: Int
    let encoding: String

    static let pcm16kMono = VoiceAudioFormat(sampleRateHz: 16_000, channels: 1, encoding: "pcm16le")
}

/// One captured microphone frame ready to stream to the core unified voice engine.
struct VoiceAudioChunk: Sendable, Equatable {
    let data: Data
    let rmsLevel: Float
    let sequence: UInt64
}

/// Clean microphone capture contract for the upcoming unified voice client (dictation and Live Duet).
/// OS speech recognition engines are intentionally absent; the Sikemux core owns STT and Duet.
@MainActor
protocol VoiceAudioCaptureEngine: AnyObject {
    var format: VoiceAudioFormat { get }
    func start(onEvent: @escaping @MainActor (VoiceCaptureEvent) -> Void) async throws(VoiceCaptureProblem)
    func stop()
    func cancel()
}

enum VoiceCaptureEvent: Sendable {
    case chunk(VoiceAudioChunk)
    case level(Float)
    case ended(VoiceCaptureProblem?)
}

enum VoiceCaptureProblem: Error, Sendable, Equatable {
    case microphoneDenied
    case unavailable
    case noMicrophone
    case failed(String)

    var message: String {
        switch self {
        case .microphoneDenied: String(localized: "Sikemux needs the microphone to listen.")
        case .unavailable: String(localized: "Voice capture is not available right now.")
        case .noMicrophone:
            #if targetEnvironment(simulator)
                String(localized: "The simulator has no microphone to listen with.")
            #else
                String(localized: "No microphone is free to listen with.")
            #endif
        case .failed(let reason): String(localized: "Voice capture stopped: \(reason)")
        }
    }

    var opensSettings: Bool { self == .microphoneDenied }
}

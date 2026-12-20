import Foundation

/// Something that turns the person's voice into text while they speak: the phone's own recognizer now, a host's
/// model later. The composer drives any of them the same way.
@MainActor
protocol VoiceDictationEngine: AnyObject {
    /// Asks for what it needs and starts listening. Events then arrive until `.ended`.
    func start(onEvent: @escaping @MainActor (DictationEvent) -> Void) async throws(DictationProblem)
    /// Stops listening and sends the last words it heard, then `.ended`.
    func finish()
    /// Stops at once and sends nothing more.
    func cancel()
}

enum DictationEvent: Sendable {
    /// Everything heard since `start`, words still settling included.
    case transcript(String)
    /// How loud the voice is now, from 0 to 1.
    case level(Float)
    /// Listening is over; a problem when it ended on one before hearing anything.
    case ended(DictationProblem?)
}

enum DictationProblem: Error, Sendable, Equatable {
    case microphoneDenied
    case speechDenied
    case unavailable
    case noMicrophone
    case failed(String)

    var message: String {
        switch self {
        case .microphoneDenied: String(localized: "Sikemux needs the microphone to take dictation.")
        case .speechDenied: String(localized: "Sikemux needs speech recognition to take dictation.")
        case .unavailable: String(localized: "Dictation is not available for your language right now.")
        case .noMicrophone:
            #if targetEnvironment(simulator)
                String(localized: "The simulator has no microphone to listen with.")
            #else
                String(localized: "No microphone is free to listen with.")
            #endif
        case .failed(let reason): String(localized: "Dictation stopped: \(reason)")
        }
    }

    /// The person can fix it in the app's settings.
    var opensSettings: Bool { self == .microphoneDenied || self == .speechDenied }
}

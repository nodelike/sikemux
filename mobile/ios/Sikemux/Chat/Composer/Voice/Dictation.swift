import Observation
import SwiftUI

/// The composer's dictation: listens through an engine, holds what it heard apart from the draft, and hands it over
/// only on Done or Send, so the draft is never touched while the person speaks.
@MainActor
@Observable
final class Dictation {
    enum Phase: Equatable { case idle, starting, listening, finishing }

    /// Loudness samples the waveform draws, oldest first.
    static let bars = 28

    private(set) var phase = Phase.idle
    private(set) var heard = ""
    private(set) var levels = [Float](repeating: 0, count: bars)
    private(set) var startedAt = Date.now
    var problem: DictationProblem?

    @ObservationIgnored private var engine: (any VoiceDictationEngine)?
    @ObservationIgnored private let makeEngine: @MainActor () -> any VoiceDictationEngine
    /// Where the words go when listening ends, nil when they are thrown away.
    @ObservationIgnored private var deliver: ((String) -> Void)?
    @ObservationIgnored private var smoothed: Float = 0

    init(makeEngine: @escaping @MainActor () -> any VoiceDictationEngine = Dictation.defaultEngine) {
        self.makeEngine = makeEngine
    }

    var active: Bool { phase != .idle }

    func start() {
        guard phase == .idle else { return }
        problem = nil
        heard = ""
        levels = Array(repeating: 0, count: Self.bars)
        smoothed = 0
        phase = .starting
        let engine = makeEngine()
        self.engine = engine
        Task { [weak self] in
            do throws(DictationProblem) {
                try await engine.start { [weak self] event in self?.handle(event) }
                guard let self, self.engine === engine else { return engine.cancel() }
                startedAt = .now
                phase = .listening
            } catch {
                guard let self, self.engine === engine else { return }
                self.engine = nil
                phase = .idle
                problem = error
                Haptics.warning()
            }
        }
    }

    /// Stops listening and gives what was heard to `deliver` once the last words settle.
    func finish(_ deliver: @escaping (String) -> Void) {
        guard let engine, phase == .listening else {
            if phase == .starting { cancel() }
            return
        }
        self.deliver = deliver
        phase = .finishing
        engine.finish()
    }

    func cancel() {
        engine?.cancel()
        engine = nil
        deliver = nil
        heard = ""
        phase = .idle
    }

    private func handle(_ event: DictationEvent) {
        switch event {
        case .transcript(let text):
            heard = text
        case .level(let value):
            // Rises at once and falls slowly, so bars do not flicker between syllables.
            smoothed = value > smoothed ? value : smoothed * 0.6 + value * 0.4
            levels.removeFirst()
            levels.append(smoothed)
        case .ended(let failure):
            let words = heard.trimmingCharacters(in: .whitespacesAndNewlines)
            let deliver = deliver
            engine = nil
            self.deliver = nil
            heard = ""
            phase = .idle
            if words.isEmpty {
                if let failure {
                    problem = failure
                    Haptics.warning()
                }
            } else if let deliver {
                deliver(words)
            } else {
                // Ended by itself (a call, a long silence): keep the words rather than lose them.
                pending = words
            }
        }
    }

    /// Words heard when listening ended by itself rather than on Done; the composer adds them to the draft.
    var pending: String?

    /// `spoken` after `text`, kept apart as `separator` says.
    static func joined(_ text: String, _ spoken: String) -> String {
        let spoken = spoken.trimmingCharacters(in: .whitespaces)
        return spoken.isEmpty ? text : text + separator(text, spoken) + spoken
    }

    /// One space, unless `text` is empty or already breaks, or `spoken` opens on punctuation.
    static func separator(_ text: String, _ spoken: String) -> String {
        guard let last = text.last, !last.isWhitespace else { return "" }
        return spoken.first.map { ",.;:!?)".contains($0) } == true ? "" : " "
    }

    static func defaultEngine() -> any VoiceDictationEngine {
        #if DEBUG
            if Showcase.current != nil { return ShowcaseDictationEngine() }
        #endif
        return NativeSpeechDictationEngine()
    }
}

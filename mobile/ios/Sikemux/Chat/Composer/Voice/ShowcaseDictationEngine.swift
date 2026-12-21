#if DEBUG
    import Foundation

    /// The showcase's pretend voice: it says one sentence word by word, so pictures of dictation need no microphone.
    @MainActor
    final class ShowcaseDictationEngine: VoiceDictationEngine {
        private static let sentence =
            "Run the phone tests again and tell me which ones still fail on the simulator"
        private var speaking: Task<Void, Never>?
        private var onEvent: (@MainActor (DictationEvent) -> Void)?

        func start(onEvent: @escaping @MainActor (DictationEvent) -> Void) async throws(DictationProblem) {
            self.onEvent = onEvent
            speaking = Task { [weak self] in
                let words = Self.sentence.split(separator: " ")
                for count in 1...words.count {
                    for step in 0..<4 {
                        try? await Task.sleep(for: .milliseconds(60))
                        guard let self, !Task.isCancelled else { return }
                        self.onEvent?(.level(0.35 + 0.5 * abs(sin(Float(count * 4 + step) * 0.9))))
                    }
                    self?.onEvent?(.transcript(words.prefix(count).joined(separator: " ")))
                }
                while !Task.isCancelled {
                    try? await Task.sleep(for: .milliseconds(80))
                    self?.onEvent?(.level(0.05))
                }
            }
        }

        func finish() {
            speaking?.cancel()
            let onEvent = onEvent
            self.onEvent = nil
            onEvent?(.ended(nil))
        }

        func cancel() {
            speaking?.cancel()
            onEvent = nil
        }
    }
#endif

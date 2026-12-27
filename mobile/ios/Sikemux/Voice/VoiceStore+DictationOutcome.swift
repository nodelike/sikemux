import Foundation
import SikemuxCore

/// What happens to the words, or the kept audio, once the host has answered.
extension VoiceStore {
    func handleUploadOutcome(_ outcome: RetainedUploadOutcome, payload: RetainedDictationPayload) {
        switch outcome {
        case .transcript(let text):
            releaseHostWatch()
            deliverTranscript(text, payload: payload)
        case .empty:
            releaseHostWatch()
            failDictation(String(localized: "No speech detected."), in: payload.target)
        case .retryable(let reason):
            holdRetryable(payload, reason: reason)
        case .failed(let message):
            releaseHostWatch()
            failDictation(message, in: payload.target)
        case .cancelled:
            break
        }
    }

    private func deliverTranscript(_ text: String, payload: RetainedDictationPayload) {
        retainedDictation = nil
        dictation = VoiceDictationState()
        if let draft = payload.draft {
            draft.write(joinVoiceTranscript(before: draft.text, spoken: text))
            payload.onDictated()
            payload.then()
        } else {
            payload.onQuickTranscript?(text)
            payload.then()
        }
        startNext()
    }

    private func holdRetryable(_ payload: RetainedDictationPayload, reason: String) {
        retainedDictation = payload
        releaseHostWatch()
        let pending = PendingRetryDictation(
            target: payload.target, bufferedBytes: payload.totalBytes,
            bufferedDurationMs: payload.durationMs, reason: reason)
        dictation = VoiceDictationState(
            phase: .retryPending(pending), target: payload.target,
            bufferedBytes: payload.totalBytes, bufferedDurationMs: payload.durationMs)
    }
}

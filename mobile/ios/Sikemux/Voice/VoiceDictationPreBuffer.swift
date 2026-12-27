import Foundation
import SikemuxCore

struct RetainedDictationPayload {
    let target: DictationTarget
    let chunks: [VoiceAudioChunk]
    let totalBytes: Int
    let durationMs: Int
    let draft: ComposerDraft?
    let onDictated: () -> Void
    let then: @MainActor () -> Void
    let onQuickTranscript: (@MainActor (String) -> Void)?

    func withQuickCallback(_ callback: (@MainActor (String) -> Void)?) -> RetainedDictationPayload {
        RetainedDictationPayload(
            target: target, chunks: chunks, totalBytes: totalBytes, durationMs: durationMs,
            draft: draft, onDictated: onDictated, then: then,
            onQuickTranscript: callback ?? onQuickTranscript)
    }

    func withTarget(_ next: DictationTarget) -> RetainedDictationPayload {
        RetainedDictationPayload(
            target: next, chunks: chunks, totalBytes: totalBytes, durationMs: durationMs,
            draft: draft, onDictated: onDictated, then: then, onQuickTranscript: onQuickTranscript)
    }
}

enum RemoteStartOutcome {
    case started(sessionId: String)
    case fatal(String)
    case keepBuffering
}

enum RetainedUploadOutcome {
    case transcript(String)
    case empty
    case retryable(String)
    case failed(String)
    case cancelled
}

enum VoiceDictationWireClient {
    private static let pollIntervalNs: UInt64 = 80_000_000

    @MainActor
    static func openWritableConnection(core: String) -> Connection? {
        guard Hub.shared.device(core)?.access != .watch else { return nil }
        guard let conn = Hub.shared.live(core).connection, conn.isOpen() else { return nil }
        return conn
    }

    @MainActor
    static func watchAndRetryHost(core: String) -> HostWatch {
        let watch = Hub.shared.watch(core)
        let live = Hub.shared.live(core)
        if case .closed = live.status, !live.settled {
            Hub.shared.retry(core)
        }
        return watch
    }

    @MainActor
    static func awaitWritableConnection(core: String, seconds: TimeInterval) async -> Connection? {
        if let open = openWritableConnection(core: core) { return open }
        let deadline = Date().addingTimeInterval(seconds)
        let live = Hub.shared.live(core)
        while Date() < deadline && !Task.isCancelled {
            if let open = openWritableConnection(core: core) { return open }
            if live.settled || Hub.shared.device(core)?.access == .watch { return nil }
            try? await Task.sleep(nanoseconds: pollIntervalNs)
        }
        return openWritableConnection(core: core)
    }

    @MainActor
    static func establishSession(
        target: DictationTarget,
        format: VoiceAudioFormat,
        polish: Bool,
        waitSeconds: TimeInterval,
        isStillRecording: @MainActor () -> Bool
    ) async -> RemoteStartOutcome {
        guard let connection = await awaitWritableConnection(core: target.core, seconds: waitSeconds) else {
            return .keepBuffering
        }
        guard isStillRecording() else { return .keepBuffering }
        do {
            let sessionId = try await startRemoteSession(
                connection: connection, target: target, format: format, polish: polish)
            guard isStillRecording() else {
                discardRemoteSession(connection: connection, sessionId: sessionId)
                return .keepBuffering
            }
            return .started(sessionId: sessionId)
        } catch {
            guard isStillRecording(), !VoiceWireError.isTransientConnectionError(error) else {
                return .keepBuffering
            }
            let msg = VoiceWireError.format(
                error, detail: problem(error),
                fallback: String(localized: "Could not start voice dictation on this host."))
            return .fatal(msg)
        }
    }

    @MainActor
    static func finishLiveSession(
        sessionId: String,
        payload: RetainedDictationPayload,
        polish: Bool,
        uploadError: String?,
        isCurrent: @MainActor () -> Bool
    ) async -> RetainedUploadOutcome {
        guard let connection = openWritableConnection(core: payload.target.core) else {
            return !payload.chunks.isEmpty
                ? .retryable(
                    String(localized: "Host disconnected before dictation finished. Your recording is saved."))
                : .failed(String(localized: "Host disconnected before dictation finished."))
        }
        do {
            let text = try await stopRemoteSession(
                connection: connection, sessionId: sessionId,
                polish: polish, draftContext: payload.draft?.text)
            guard isCurrent() else { return .cancelled }
            if !text.isEmpty { return .transcript(text) }
            return uploadError.map { .failed($0) } ?? .empty
        } catch {
            guard isCurrent() else { return .cancelled }
            if !payload.chunks.isEmpty && (!connection.isOpen() || VoiceWireError.isTransientConnectionError(error)) {
                return .retryable(
                    String(localized: "Host disconnected before transcription finished. Your recording is saved."))
            }
            let msg = VoiceWireError.format(
                error, detail: problem(error), fallback: String(localized: "Voice dictation failed on the host."))
            return .failed(msg)
        }
    }

    @MainActor
    static func uploadRetained(
        payload: RetainedDictationPayload,
        format: VoiceAudioFormat,
        polish: Bool,
        waitSeconds: TimeInterval,
        isCurrent: @MainActor () -> Bool
    ) async -> RetainedUploadOutcome {
        if Hub.shared.device(payload.target.core)?.access == .watch {
            return .failed(String(localized: "This phone only has watch access to this host."))
        }
        guard let connection = await awaitWritableConnection(core: payload.target.core, seconds: waitSeconds) else {
            return isCurrent()
                ? .retryable(
                    String(localized: "Host is still offline. Your recording is saved — retry when reconnected."))
                : .cancelled
        }
        guard isCurrent() else { return .cancelled }
        do {
            let sessionId = try await startRemoteSession(
                connection: connection, target: payload.target, format: format, polish: polish)
            let lastIndex = payload.chunks.count - 1
            for (index, chunk) in payload.chunks.enumerated() {
                guard isCurrent() else {
                    discardRemoteSession(connection: connection, sessionId: sessionId)
                    return .cancelled
                }
                _ = try await sendAudioChunk(
                    connection: connection, sessionId: sessionId,
                    chunk: chunk, sequence: UInt64(index + 1), isFinal: index == lastIndex)
            }
            let text = try await stopRemoteSession(
                connection: connection, sessionId: sessionId,
                polish: polish, draftContext: payload.draft?.text)
            guard isCurrent() else { return .cancelled }
            return text.isEmpty ? .empty : .transcript(text)
        } catch {
            guard isCurrent() else { return .cancelled }
            if !connection.isOpen() || VoiceWireError.isTransientConnectionError(error) {
                return .retryable(
                    String(localized: "Host disconnected while uploading audio. Retry when reconnected."))
            }
            let msg = VoiceWireError.format(
                error, detail: problem(error), fallback: String(localized: "Voice dictation failed on the host."))
            return .failed(msg)
        }
    }

    static func startRemoteSession(
        connection: Connection,
        target: DictationTarget,
        format: VoiceAudioFormat,
        polish: Bool
    ) async throws -> String {
        let params = VoiceDictationStartWire(
            project: target.project,
            agentId: target.agentId,
            sampleRateHz: format.sampleRateHz,
            channels: format.channels,
            encoding: format.encoding,
            polish: polish
        )
        let paramsJson = (try? String(data: JSONEncoder().encode(params), encoding: .utf8)) ?? "{}"
        let raw = try await connection.call(method: "voiceDictationStart", paramsJson: paramsJson)
        let decoded = try JSONDecoder().decode(VoiceDictationSessionWire.self, from: Data(raw.utf8))
        return decoded.sessionId
    }

    static func sendAudioChunk(
        connection: Connection,
        sessionId: String,
        chunk: VoiceAudioChunk,
        sequence: UInt64,
        isFinal: Bool
    ) async throws -> String? {
        let wire = VoiceDictationAudioWire(
            sessionId: sessionId,
            audioBase64: chunk.data.base64EncodedString(),
            sequence: sequence,
            isFinal: isFinal
        )
        guard let data = try? JSONEncoder().encode(wire),
            let json = String(data: data, encoding: .utf8)
        else { return nil }
        let resp = try await connection.call(method: "voiceDictationAudio", paramsJson: json)
        let ack = try? JSONDecoder().decode(VoiceDictationChunkWire.self, from: Data(resp.utf8))
        let partial = ack?.partialText?.trimmingCharacters(in: .whitespacesAndNewlines)
        return partial?.isEmpty == false ? partial : nil
    }

    static func stopRemoteSession(
        connection: Connection,
        sessionId: String,
        polish: Bool,
        draftContext: String?
    ) async throws -> String {
        let ctx = draftContext?.isEmpty == true ? nil : draftContext
        let params = VoiceDictationStopWire(
            sessionId: sessionId, cancel: false, polish: polish, draftContext: ctx)
        let paramsJson = (try? String(data: JSONEncoder().encode(params), encoding: .utf8)) ?? "{}"
        let raw = try await connection.call(method: "voiceDictationStop", paramsJson: paramsJson)
        let result = try JSONDecoder().decode(VoiceDictationResultWire.self, from: Data(raw.utf8))
        return result.bestText
    }

    static func discardRemoteSession(connection: Connection, sessionId: String) {
        Task {
            _ = try? await connection.call(
                method: "voiceDictationStop", paramsJson: #"{"sessionId":"\#(sessionId)","cancel":true}"#)
        }
    }
}

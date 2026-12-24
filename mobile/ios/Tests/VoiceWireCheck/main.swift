import Foundation

private struct SampleError: LocalizedError {
    let errorDescription: String?
}

@main
struct VoiceWireCheck {
    static func main() throws {
        // 1. Core VoiceDictationResult camelCase decoding prefers polishedText, falls back to rawText.
        let polishedJson =
            #"{"sessionId":"vd-1","provider":"local_parakeet","rawText":"um hello","polishedText":"Hello."}"#
        let polished = try JSONDecoder().decode(VoiceDictationResultWire.self, from: Data(polishedJson.utf8))
        precondition(polished.bestText == "Hello.", "expected polishedText, got \(polished.bestText)")

        let rawFallbackJson = #"{"sessionId":"vd-1","rawText":"  raw transcript  ","polishedText":"   "}"#
        let rawFallback = try JSONDecoder().decode(VoiceDictationResultWire.self, from: Data(rawFallbackJson.utf8))
        precondition(rawFallback.bestText == "raw transcript", "expected rawText fallback, got \(rawFallback.bestText)")

        let emptyJson = #"{"sessionId":"vd-1","rawText":"","polishedText":""}"#
        let empty = try JSONDecoder().decode(VoiceDictationResultWire.self, from: Data(emptyJson.utf8))
        precondition(empty.bestText.isEmpty, "expected empty transcript")

        // 2. Chunk audio wire matches Core's audioBase64 + sequence + isFinal schema.
        let chunk = VoiceDictationAudioWire(sessionId: "vd-1", audioBase64: "AAAA", sequence: 7, isFinal: true)
        let chunkData = try JSONEncoder().encode(chunk)
        let chunkObj = try JSONSerialization.jsonObject(with: chunkData) as? [String: Any]
        precondition(chunkObj?["audioBase64"] as? String == "AAAA")
        precondition((chunkObj?["sequence"] as? NSNumber)?.uint64Value == 7)
        precondition(chunkObj?["isFinal"] as? Bool == true)

        // 3. Real Core errors surface verbatim; only unsupported RPC errors prompt to update host.
        let missingModels = SampleError(
            errorDescription: "Local Parakeet speech models are not installed on this host."
        )
        precondition(!VoiceWireError.isUnsupportedRpc(missingModels))
        precondition(
            VoiceWireError.format(missingModels, fallback: "fallback")
                == "Local Parakeet speech models are not installed on this host."
        )

        let unknownMethod = SampleError(errorDescription: "unknown method voiceDictationStart")
        precondition(VoiceWireError.isUnsupportedRpc(unknownMethod))
        precondition(
            VoiceWireError.format(unknownMethod, fallback: "fallback")
                == "Update your host to use unified dictation."
        )

        // 4. Perceptual dBFS meter animates normal speech clearly above waveform floor.
        precondition(VoiceAudioLevel.fromRms(0) == 0)
        precondition(VoiceAudioLevel.fromRms(0.001) == 0)
        let normalSpeech = VoiceAudioLevel.fromRms(0.032)  // ~ -30 dBFS
        precondition(normalSpeech > 0.4 && normalSpeech < 0.65, "normal speech level \(normalSpeech)")
        precondition(VoiceAudioLevel.fromRms(0.5) == 1)

        print("ok")
    }
}

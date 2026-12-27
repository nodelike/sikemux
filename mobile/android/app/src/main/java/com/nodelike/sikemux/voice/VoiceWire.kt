package com.nodelike.sikemux.voice

import android.content.SharedPreferences
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.problemOf
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import java.util.Base64

internal object VoiceWire {
    private const val KEY_ENGINE = "engine"
    private const val KEY_SPEAKING_VOICE = "speaking_voice"
    private const val KEY_DEFAULT_AGENT = "default_agent"
    private const val KEY_CLEANUP = "cleanup_dictation"
    private const val KEY_CAPTIONS = "live_captions"
    private const val KEY_SAVE_CALLS = "save_calls_to_chat"

    private const val PROVIDER_AUTO = "auto"
    private const val PROVIDER_LOCAL_PARAKEET = "local_parakeet"
    private const val ENCODING_PCM16LE = "pcm16le"
    private const val MONO_CHANNELS = 1
    private const val PHASE_BARGE_IN = "barge_in"

    fun loadConfig(prefs: SharedPreferences): VoiceConfig =
        VoiceConfig(
            engine = VoiceEngineChoice.fromWire(prefs.getString(KEY_ENGINE, null)),
            speakingVoice = VoiceSpeakingStyle.fromWire(prefs.getString(KEY_SPEAKING_VOICE, null)),
            defaultAgent = prefs.getString(KEY_DEFAULT_AGENT, null) ?: "@Chief",
            cleanupDictation = prefs.getBoolean(KEY_CLEANUP, true),
            liveCaptions = prefs.getBoolean(KEY_CAPTIONS, true),
            saveCallsToChat = prefs.getBoolean(KEY_SAVE_CALLS, true),
        )

    fun saveConfig(
        prefs: SharedPreferences,
        config: VoiceConfig,
    ) {
        prefs.edit()
            .putString(KEY_ENGINE, config.engine.wireValue)
            .putString(KEY_SPEAKING_VOICE, config.speakingVoice.wireValue)
            .putString(KEY_DEFAULT_AGENT, config.defaultAgent)
            .putBoolean(KEY_CLEANUP, config.cleanupDictation)
            .putBoolean(KEY_CAPTIONS, config.liveCaptions)
            .putBoolean(KEY_SAVE_CALLS, config.saveCallsToChat)
            .apply()
    }

    fun encodeConfig(config: VoiceConfig): String {
        val (dictationProvider, localMacFallback) =
            when (config.engine) {
                VoiceEngineChoice.AUTO -> PROVIDER_AUTO to true
                VoiceEngineChoice.CLOUD -> PROVIDER_AUTO to false
                VoiceEngineChoice.OFFLINE -> PROVIDER_LOCAL_PARAKEET to true
            }
        return buildJsonObject {
            put("dictationProvider", JsonPrimitive(dictationProvider))
            put("localMacFallback", JsonPrimitive(localMacFallback))
            put("polishEnabled", JsonPrimitive(config.cleanupDictation))
            put("speakingVoice", JsonPrimitive(config.speakingVoice.wireValue))
            put("defaultAgent", JsonPrimitive(config.defaultAgent))
            put("liveCaptions", JsonPrimitive(config.liveCaptions))
            put("saveCallsToChat", JsonPrimitive(config.saveCallsToChat))
        }.toString()
    }

    fun encodeDictationStart(
        target: DictationTarget,
        polish: Boolean,
        sampleRateHz: Int,
    ): String =
        buildJsonObject {
            target.agentId?.let { put("agentId", JsonPrimitive(it)) }
            target.project?.let { put("project", JsonPrimitive(it)) }
            put("polish", JsonPrimitive(polish))
            put("sampleRateHz", JsonPrimitive(sampleRateHz))
            put("channels", JsonPrimitive(MONO_CHANNELS))
            put("encoding", JsonPrimitive(ENCODING_PCM16LE))
        }.toString()

    fun encodeDictationStop(
        sessionId: String,
        cancel: Boolean,
        polish: Boolean? = null,
    ): String =
        buildJsonObject {
            put("sessionId", JsonPrimitive(sessionId))
            put("cancel", JsonPrimitive(cancel))
            if (!cancel && polish != null) {
                put("polish", JsonPrimitive(polish))
            }
        }.toString()

    fun encodeAudioChunk(
        sessionId: String,
        chunk: VoiceAudioChunk,
    ): String =
        buildJsonObject {
            put("sessionId", JsonPrimitive(sessionId))
            put("audioBase64", JsonPrimitive(Base64.getEncoder().encodeToString(chunk.pcm16)))
            put("sequence", JsonPrimitive(chunk.sequence))
            put("isFinal", JsonPrimitive(chunk.isFinal))
        }.toString()

    fun encodeCallStart(
        agentId: String,
        agentName: String,
        sampleRateHz: Int,
    ): String =
        buildJsonObject {
            put("agentId", JsonPrimitive(agentId))
            put("agentName", JsonPrimitive(agentName))
            put("sampleRateHz", JsonPrimitive(sampleRateHz))
        }.toString()

    fun encodeCallInterrupt(sessionId: String): String =
        buildJsonObject {
            put("sessionId", JsonPrimitive(sessionId))
            put("phase", JsonPrimitive(PHASE_BARGE_IN))
        }.toString()

    fun encodeCallUpdate(
        sessionId: String,
        phase: VoiceCallPhase,
        muted: Boolean,
    ): String =
        buildJsonObject {
            put("sessionId", JsonPrimitive(sessionId))
            put("phase", JsonPrimitive(callPhaseWireValue(phase)))
            put("muted", JsonPrimitive(muted))
        }.toString()

    fun encodeSessionOnly(sessionId: String): String =
        buildJsonObject { put("sessionId", JsonPrimitive(sessionId)) }.toString()

    fun parseConfig(
        raw: String,
        base: VoiceConfig,
    ): VoiceConfig? =
        runCatching {
            val obj = WireJson.parseToJsonElement(raw).jsonObject
            val engine =
                parseEngineChoice(
                    dictationProvider = obj.str("dictationProvider"),
                    localMacFallback = obj.bool("localMacFallback"),
                    legacyEngine = obj.str("engine"),
                    fallback = base.engine,
                )
            base.copy(
                engine = engine,
                speakingVoice =
                    VoiceSpeakingStyle.fromWire(obj.str("speakingVoice") ?: base.speakingVoice.wireValue),
                defaultAgent = obj.str("defaultAgent")?.ifBlank { null } ?: base.defaultAgent,
                cleanupDictation =
                    obj.bool("polishEnabled")
                        ?: obj.bool("cleanupDictation")
                        ?: base.cleanupDictation,
                liveCaptions = obj.bool("liveCaptions") ?: base.liveCaptions,
                saveCallsToChat = obj.bool("saveCallsToChat") ?: base.saveCallsToChat,
            )
        }.getOrNull()

    fun parseDictationTranscript(raw: String): String? =
        extractString(raw, "polishedText", "rawText", "cleanedText", "text", "transcript")

    fun parseDictationPartial(raw: String): String? = extractString(raw, "partialText")

    fun extractString(
        raw: String,
        vararg keys: String,
    ): String? =
        runCatching {
            val obj = WireJson.parseToJsonElement(raw).jsonObject
            keys.firstNotNullOfOrNull { key -> obj.str(key)?.trim()?.ifBlank { null } }
        }.getOrNull()

    fun isUnsupportedRpc(err: Throwable): Boolean {
        val msg = err.message.orEmpty().lowercase()
        return msg.contains("unknown method") ||
            msg.contains("not found") ||
            msg.contains("unsupported") ||
            msg.contains("unimplemented")
    }

    fun formatRpcError(
        err: Throwable,
        fallback: String,
    ): String =
        if (isUnsupportedRpc(err)) {
            "Update your host to enable unified voice."
        } else if (err.message.isNullOrBlank()) {
            fallback
        } else {
            problemOf(err).trim()
        }

    private fun parseEngineChoice(
        dictationProvider: String?,
        localMacFallback: Boolean?,
        legacyEngine: String?,
        fallback: VoiceEngineChoice,
    ): VoiceEngineChoice =
        when (dictationProvider?.lowercase()) {
            PROVIDER_LOCAL_PARAKEET -> VoiceEngineChoice.OFFLINE
            "managed_edge", "elevenlabs_scribe", "deepgram_nova3" -> VoiceEngineChoice.CLOUD
            PROVIDER_AUTO ->
                if (localMacFallback == false) VoiceEngineChoice.CLOUD else VoiceEngineChoice.AUTO
            null ->
                if (legacyEngine != null) VoiceEngineChoice.fromWire(legacyEngine) else fallback
            else -> fallback
        }

    private fun callPhaseWireValue(phase: VoiceCallPhase): String =
        when (phase) {
            VoiceCallPhase.IDLE, VoiceCallPhase.CONNECTING, VoiceCallPhase.LISTENING -> "listening"
            VoiceCallPhase.THINKING -> "thinking"
            VoiceCallPhase.SPEAKING -> "speaking"
            VoiceCallPhase.BARGE_IN -> PHASE_BARGE_IN
            VoiceCallPhase.MUTED -> "muted"
        }

    private fun JsonObject.str(key: String): String? = this[key]?.jsonPrimitive?.contentOrNull

    private fun JsonObject.bool(key: String): Boolean? = this[key]?.jsonPrimitive?.booleanOrNull
}

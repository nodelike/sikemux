package com.nodelike.sikemux.voice

import android.content.SharedPreferences
import android.util.Base64
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

internal object VoiceWire {
    private const val KEY_ENGINE = "engine"
    private const val KEY_SPEAKING_VOICE = "speaking_voice"
    private const val KEY_DEFAULT_AGENT = "default_agent"
    private const val KEY_CLEANUP = "cleanup_dictation"
    private const val KEY_CAPTIONS = "live_captions"
    private const val KEY_SAVE_CALLS = "save_calls_to_chat"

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

    fun encodeConfig(config: VoiceConfig): String =
        buildJsonObject {
            put("engine", JsonPrimitive(config.engine.wireValue))
            put("speakingVoice", JsonPrimitive(config.speakingVoice.wireValue))
            put("defaultAgent", JsonPrimitive(config.defaultAgent))
            put("cleanupDictation", JsonPrimitive(config.cleanupDictation))
            put("liveCaptions", JsonPrimitive(config.liveCaptions))
            put("saveCallsToChat", JsonPrimitive(config.saveCallsToChat))
        }.toString()

    fun encodeDictationStart(
        agentId: String,
        cleanup: Boolean,
        sampleRateHz: Int,
    ): String =
        buildJsonObject {
            put("agentId", JsonPrimitive(agentId))
            put("cleanup", JsonPrimitive(cleanup))
            put("sampleRateHz", JsonPrimitive(sampleRateHz))
        }.toString()

    fun encodeDictationStop(
        sessionId: String,
        cancel: Boolean,
    ): String =
        buildJsonObject {
            put("sessionId", JsonPrimitive(sessionId))
            put("cancel", JsonPrimitive(cancel))
        }.toString()

    fun encodeAudioChunk(
        sessionId: String,
        chunk: VoiceAudioChunk,
    ): String =
        buildJsonObject {
            put("sessionId", JsonPrimitive(sessionId))
            put("seq", JsonPrimitive(chunk.sequence))
            put("pcm16Base64", JsonPrimitive(Base64.encodeToString(chunk.pcm16, Base64.NO_WRAP)))
        }.toString()

    fun encodeCallStart(
        agentId: String,
        config: VoiceConfig,
    ): String =
        buildJsonObject {
            put("agentId", JsonPrimitive(agentId))
            put("saveToChat", JsonPrimitive(config.saveCallsToChat))
            put("speakingVoice", JsonPrimitive(config.speakingVoice.wireValue))
        }.toString()

    fun encodeCallInterrupt(sessionId: String): String =
        buildJsonObject {
            put("sessionId", JsonPrimitive(sessionId))
            put("action", JsonPrimitive("interrupt"))
        }.toString()

    fun encodeSessionOnly(sessionId: String): String =
        buildJsonObject { put("sessionId", JsonPrimitive(sessionId)) }.toString()

    fun parseConfig(
        raw: String,
        base: VoiceConfig,
    ): VoiceConfig? =
        runCatching {
            val obj = WireJson.parseToJsonElement(raw).jsonObject
            base.copy(
                engine = VoiceEngineChoice.fromWire(obj.str("engine") ?: base.engine.wireValue),
                speakingVoice =
                    VoiceSpeakingStyle.fromWire(obj.str("speakingVoice") ?: base.speakingVoice.wireValue),
                defaultAgent = obj.str("defaultAgent")?.ifBlank { null } ?: base.defaultAgent,
                cleanupDictation = obj.bool("cleanupDictation") ?: base.cleanupDictation,
                liveCaptions = obj.bool("liveCaptions") ?: base.liveCaptions,
                saveCallsToChat = obj.bool("saveCallsToChat") ?: base.saveCallsToChat,
            )
        }.getOrNull()

    fun extractString(
        raw: String,
        vararg keys: String,
    ): String? =
        runCatching {
            val obj = WireJson.parseToJsonElement(raw).jsonObject
            keys.firstNotNullOfOrNull { key -> obj.str(key)?.ifBlank { null } }
        }.getOrNull()

    fun isUnsupportedRpc(err: Throwable): Boolean {
        val msg = err.message.orEmpty().lowercase()
        return msg.contains("unknown method") ||
            msg.contains("not found") ||
            msg.contains("unsupported") ||
            msg.contains("unimplemented")
    }

    private fun JsonObject.str(key: String): String? = this[key]?.jsonPrimitive?.contentOrNull

    private fun JsonObject.bool(key: String): Boolean? = this[key]?.jsonPrimitive?.booleanOrNull
}

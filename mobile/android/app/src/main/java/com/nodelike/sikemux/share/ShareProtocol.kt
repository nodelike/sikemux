package com.nodelike.sikemux.share

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonPrimitive

@Immutable
enum class ShareEndReason(val wire: String) {
    Stopped("stopped"),
    Expired("expired"),
    Unknown("unknown"),
    ;

    companion object {
        fun fromWire(raw: String?): ShareEndReason = entries.firstOrNull { it.wire == raw } ?: Unknown
    }
}

object ShareCloseCode {
    const val UNAUTHENTICATED = 4401
    const val NOT_FOUND = 4404
    const val ENDED = 4410
    const val OVER_LIMIT = 4429
}

@Immutable
@Serializable
data class WireShareFrame(
    val seq: Int,
    val snapshot: Boolean = false,
    val sealed: String,
)

@Immutable
sealed interface ShareServerMessage {
    data object Challenge : ShareServerMessage

    @Immutable
    data class Ready(
        val heartbeatMs: Int,
        val expiresAt: String? = null,
        val hostOnline: Boolean = false,
        val authExpiresAt: String? = null,
    ) : ShareServerMessage

    @Immutable
    data class Frames(val frames: List<WireShareFrame>) : ShareServerMessage

    @Immutable
    data class Answer(val sealed: String) : ShareServerMessage

    @Immutable
    data class Host(val online: Boolean) : ShareServerMessage

    @Immutable
    data class Ended(val reason: ShareEndReason) : ShareServerMessage

    data object Ping : ShareServerMessage

    data object Unknown : ShareServerMessage

    companion object {
        fun decode(raw: String): ShareServerMessage? {
            val obj = runCatching { WireJson.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: return null
            val type = obj["type"]?.jsonPrimitive?.contentOrNull ?: return null
            return when (type) {
                "challenge" -> Challenge
                "ready" -> decodeReady(obj)
                "frames" -> decodeFrames(obj)
                "answer" -> obj["sealed"]?.jsonPrimitive?.contentOrNull?.let(::Answer)
                "host" -> Host(online = obj["online"]?.jsonPrimitive?.contentOrNull == "true")
                "ended" -> Ended(ShareEndReason.fromWire(obj["reason"]?.jsonPrimitive?.contentOrNull))
                "ping" -> Ping
                else -> Unknown
            }
        }

        private fun decodeReady(obj: JsonObject): Ready =
            Ready(
                heartbeatMs = obj["heartbeatMs"]?.jsonPrimitive?.contentOrNull?.toIntOrNull() ?: 30_000,
                expiresAt = obj["expiresAt"]?.jsonPrimitive?.contentOrNull,
                hostOnline = obj["hostOnline"]?.jsonPrimitive?.contentOrNull == "true",
                authExpiresAt = obj["authExpiresAt"]?.jsonPrimitive?.contentOrNull,
            )

        private fun decodeFrames(obj: JsonObject): Frames? {
            val framesEl: JsonElement = obj["frames"] ?: return null
            val list =
                runCatching { WireJson.decodeFromJsonElement<List<WireShareFrame>>(framesEl) }.getOrNull()
                    ?: return null
            return Frames(list)
        }
    }
}

object ShareClientEncoder {
    const val PONG: String = """{"type":"pong"}"""

    fun hello(
        token: String?,
        shareId: String,
        proof: String,
        since: Int?,
    ): String {
        val fields =
            LinkedHashMap<String, JsonElement>().apply {
                put("type", JsonPrimitive("hello"))
                put("role", JsonPrimitive("viewer"))
                if (token != null) put("token", JsonPrimitive(token))
                put("share", JsonPrimitive(shareId))
                put("proof", JsonPrimitive(proof))
                if (since != null) put("since", JsonPrimitive(since))
            }
        return JsonObject(fields).toString()
    }

    fun ask(sealed: String): String =
        JsonObject(mapOf("type" to JsonPrimitive("ask"), "sealed" to JsonPrimitive(sealed))).toString()

    fun auth(token: String): String =
        JsonObject(mapOf("type" to JsonPrimitive("auth"), "token" to JsonPrimitive(token))).toString()
}

package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.RevokeReason
import kotlinx.serialization.SerializationException
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import java.time.Instant
import java.time.format.DateTimeParseException
import kotlin.math.min
import kotlin.math.pow

sealed interface LiveServerMessage {
    data class Challenge(
        val nonce: String,
    ) : LiveServerMessage

    data class Ready(
        val heartbeatMs: Long,
    ) : LiveServerMessage

    data class Events(
        val events: List<AccountEvent>,
    ) : LiveServerMessage

    data object Reset : LiveServerMessage

    data object Ping : LiveServerMessage

    data class Bye(
        val reconnectAfterMs: Long,
    ) : LiveServerMessage

    data class Revoked(
        val reason: RevokeReason,
    ) : LiveServerMessage

    data object Other : LiveServerMessage

    companion object {
        fun parse(text: String): LiveServerMessage =
            try {
                read(accountJson.parseToJsonElement(text).jsonObject)
            } catch (ignored: SerializationException) {
                Other
            } catch (ignored: IllegalArgumentException) {
                Other
            }

        private fun read(message: JsonObject): LiveServerMessage {
            fun text(name: String) = message[name]?.jsonPrimitive?.contentOrNull

            fun number(name: String) = message[name]?.jsonPrimitive?.longOrNull
            return when (text("type")) {
                "challenge" -> text("nonce")?.let(::Challenge)
                "ready" -> Ready(number("heartbeatMs") ?: DEFAULT_HEARTBEAT_MS)
                "events" ->
                    message["events"]?.let {
                        Events(accountJson.decodeFromJsonElement(ListSerializer(AccountEvent.serializer()), it))
                    }
                "reset" -> Reset
                "ping" -> Ping
                "bye" -> Bye(number("reconnectAfterMs") ?: 0L)
                "revoked" ->
                    message["reason"]?.let { Revoked(accountJson.decodeFromJsonElement(RevokeReason.serializer(), it)) }
                else -> null
            } ?: Other
        }

        const val DEFAULT_HEARTBEAT_MS = 25_000L
    }
}

data class LiveNews(
    val gone: RevokeReason? = null,
    val hostsChanged: Boolean = false,
    val stashChanged: Boolean = false,
    val added: List<String> = emptyList(),
    val mark: Long,
)

fun readLiveEvents(
    events: List<AccountEvent>,
    mark: Long,
    ownKey: String,
    nowMillis: Long,
): LiveNews {
    var news = LiveNews(mark = mark)
    for (event in events.filter { it.id > mark }.sortedBy { it.id }) {
        news = news.copy(mark = event.id)
        news =
            when {
                event.type == AccountEventType.AccountDeleted -> news.copy(gone = RevokeReason.ACCOUNT_DELETED)
                event.type == AccountEventType.DeviceRevoked && event.key == ownKey ->
                    news.copy(gone = event.reason ?: RevokeReason.REMOVED)
                event.type.isStash -> news.copy(stashChanged = true)
                event.type == AccountEventType.DeviceAdded && event.key != null && event.key != ownKey &&
                    isRecent(event.at, nowMillis) -> news.copy(added = news.added + event.key)
                else -> news
            }
        if (event.role == DeviceRole.Host) news = news.copy(hostsChanged = true)
        if (news.gone != null) break
    }
    return news
}

private const val RECENT_MILLIS = 10 * 60 * 1_000L

private fun isRecent(
    at: String,
    nowMillis: Long,
): Boolean =
    try {
        nowMillis - Instant.parse(at).toEpochMilli() <= RECENT_MILLIS
    } catch (ignored: DateTimeParseException) {
        false
    }

fun retryDelayMillis(
    attempt: Int,
    random: Double,
): Long {
    val ceiling = min(MAX_RETRY_SECONDS, 2.0.pow(attempt))
    return ((ceiling / 2 + random * ceiling / 2) * MILLIS_PER_SECOND).toLong()
}

private const val MAX_RETRY_SECONDS = 60.0
private const val MILLIS_PER_SECOND = 1_000.0

fun liveHello(
    key: String,
    signature: String,
    token: String?,
    version: String,
): String =
    buildJsonObject {
        put("type", "hello")
        put("role", "client")
        put("key", key)
        put("signature", signature)
        token?.let { put("token", it) }
        putJsonObject("app") {
            put("platform", "android")
            put("version", version)
        }
    }.toString()

fun liveAck(id: Long): String =
    buildJsonObject {
        put("type", "ack")
        put("id", id)
    }.toString()

const val LIVE_PONG = """{"type":"pong"}"""

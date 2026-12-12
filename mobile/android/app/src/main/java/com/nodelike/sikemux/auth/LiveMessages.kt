package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.RevokeReason
import kotlinx.serialization.SerializationException
import java.time.Instant
import java.time.format.DateTimeParseException
import kotlin.math.min
import kotlin.math.pow

const val DEFAULT_LIVE_HEARTBEAT_MS = 25_000L

val AccountEventType.isStash: Boolean
    get() =
        this == AccountEventType.StashAdded ||
            this == AccountEventType.StashChanged ||
            this == AccountEventType.StashRemoved ||
            this == AccountEventType.StashSeen

fun parseLiveServerMessage(text: String): LiveServerMessage =
    try {
        accountJson.decodeFromString(LiveServerMessage.serializer(), text)
    } catch (_: SerializationException) {
        LiveServerMessage.Unknown
    } catch (_: IllegalArgumentException) {
        LiveServerMessage.Unknown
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
    } catch (_: DateTimeParseException) {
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
    accountJson.encodeToString(
        LiveHello.serializer(),
        LiveHello(
            role = LiveRole.Client,
            key = key,
            signature = signature,
            token = token,
            app = LiveApp(platform = DevicePlatform.Android, version = version),
        ),
    )

fun liveAck(id: Long): String = accountJson.encodeToString(LiveAck.serializer(), LiveAck(id = id))

val LIVE_PONG: String = accountJson.encodeToString(LivePong.serializer(), LivePong())

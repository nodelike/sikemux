package com.nodelike.sikemux.notify

import com.nodelike.sikemux.core.NotificationCard
import com.nodelike.sikemux.core.NotificationKind
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.SerializationException

const val CARD_VERSION = 1L

// Null when the host sealed a version this app does not know, or something that is not a card from `host`.
fun parseCard(
    plaintext: String,
    host: String,
): NotificationCard? =
    try {
        WireJson
            .decodeFromString(NotificationCard.serializer(), plaintext)
            .takeIf { it.v == CARD_VERSION && it.hostKey == host }
    } catch (_: SerializationException) {
        null
    } catch (_: IllegalArgumentException) {
        null
    }

val NotificationCard.answerable: Boolean
    get() = kind == NotificationKind.PERMISSION && requestId != null && allowOptionId != null && rejectOptionId != null

fun NotificationCard.timeLeft(now: Long): Long? = (expiresAt - now).takeIf { it > 0 }

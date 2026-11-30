package com.nodelike.sikemux.notify

import com.nodelike.sikemux.core.NotificationCard
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json

// What a button on a card answers: a permission request's option, or a call's option or the person's own words.
@Serializable
data class CardAnswer(
    val tag: String,
    val host: String,
    val hostName: String,
    val agent: String,
    val url: String,
    val request: String? = null,
    val call: String? = null,
    val option: String? = null,
    val allow: Boolean = false,
    val words: String? = null,
) {
    val sending: String
        get() =
            when {
                call != null -> "Answering…"
                allow -> "Allowing…"
                else -> "Rejecting…"
            }

    fun encoded(): String = json.encodeToString(serializer(), this)

    companion object {
        private val json = Json { ignoreUnknownKeys = true }

        fun decoded(text: String?): CardAnswer? =
            text?.let {
                try {
                    json.decodeFromString(serializer(), it)
                } catch (_: SerializationException) {
                    null
                } catch (_: IllegalArgumentException) {
                    null
                }
            }

        fun permission(
            card: NotificationCard,
            option: String,
            allow: Boolean,
        ) = of(card).copy(request = card.requestId, option = option, allow = allow)

        fun call(
            card: NotificationCard,
            option: String?,
        ) = of(card).copy(call = card.callId, option = option)

        private fun of(card: NotificationCard) =
            CardAnswer(card.collapseId, card.hostKey, card.hostName, card.agentId, card.url)
    }
}

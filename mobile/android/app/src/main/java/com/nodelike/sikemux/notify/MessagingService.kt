package com.nodelike.sikemux.notify

import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import com.nodelike.sikemux.core.NotificationKind

/** Takes the pushes hosts send, which carry only a sealed card, and shows them. */
class MessagingService : FirebaseMessagingService() {
    override fun onMessageReceived(message: RemoteMessage) {
        val data = message.data
        val blob = data["b"] ?: return
        val tag = data["c"] ?: return
        val kind = data["t"]
        val notifier = Notifier(applicationContext)
        if (kind == "clear") {
            notifier.cancel(tag)
            return
        }
        val keys = NotifyKeys(applicationContext)
        val phone = keys.phone ?: return
        notifier.ensureChannels()
        if (kind == "activity" || kind == "activity_end") {
            handleActivity(blob, kind == "activity_end", phone, keys, notifier)
            return
        }
        when (val opened = Envelope.open(blob, phone, keys.all())) {
            is Opened.Read -> {
                val card = parseCard(opened.plaintext, opened.host)
                when {
                    card == null -> notifier.showGeneric(tag)
                    card.kind == NotificationKind.CLEAR -> notifier.cancel(card.collapseId)
                    else -> notifier.show(card)
                }
            }
            is Opened.Unreadable -> {
                keys.unreadable(opened.host)
                notifier.showGeneric(tag)
            }
            Opened.NoKey, Opened.Unknown -> notifier.showGeneric(tag)
        }
    }

    private fun handleActivity(
        blob: String,
        ending: Boolean,
        phone: String,
        keys: NotifyKeys,
        notifier: Notifier,
    ) {
        when (val opened = Envelope.open(blob, phone, keys.all())) {
            is Opened.Read -> {
                val live = LiveAgents(applicationContext)
                val state =
                    if (ending) {
                        live.remove(opened.host)
                    } else {
                        val glance = parseGlance(opened.plaintext)
                        if (glance != null) live.update(opened.host, glance) else live.remove(opened.host)
                    }
                notifier.syncAgents(state)
            }
            is Opened.Unreadable -> keys.unreadable(opened.host)
            Opened.NoKey, Opened.Unknown -> Unit
        }
    }

    override fun onNewToken(token: String) {
        (applicationContext as? NotifyGraph)?.pushTokens?.syncSoon()
    }
}

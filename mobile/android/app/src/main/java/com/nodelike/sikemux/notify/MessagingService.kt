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
        val notifier = Notifier(applicationContext)
        if (data["t"] == "clear") {
            notifier.cancel(tag)
            return
        }
        val keys = NotifyKeys(applicationContext)
        val phone = keys.phone ?: return
        notifier.ensureChannels()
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

    override fun onNewToken(token: String) {
        (applicationContext as? NotifyGraph)?.pushTokens?.syncSoon()
    }
}

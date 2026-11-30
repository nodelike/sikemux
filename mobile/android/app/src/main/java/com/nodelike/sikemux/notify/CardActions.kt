package com.nodelike.sikemux.notify

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.core.NotificationCard
import java.net.URLEncoder

// The buttons a card carries and the intents behind them.
internal class CardActions(
    private val context: Context,
) {
    // Android 12 and later can ask for the phone's lock before a button answers; below that, a button opens the app.
    private val answersInPlace = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S

    fun of(card: NotificationCard): List<NotificationCompat.Action> {
        val options = card.options.orEmpty()
        return when {
            card.callId != null && options.isNotEmpty() && answersInPlace ->
                options.take(2).map { answer(CardAnswer.call(card, it.id), it.label, locked = true) } + reply(card)
            card.callId != null && options.isNotEmpty() ->
                options.take(2).map { opens(card, it.label) } + opens(card, SOMETHING_ELSE)
            card.answerable -> permission(card)
            else -> emptyList()
        }
    }

    private fun permission(card: NotificationCard): List<NotificationCompat.Action> {
        val reject =
            answer(CardAnswer.permission(card, card.rejectOptionId.orEmpty(), allow = false), "Reject", locked = false)
        val allow =
            if (answersInPlace) {
                answer(CardAnswer.permission(card, card.allowOptionId.orEmpty(), allow = true), "Allow", locked = true)
            } else {
                opens(card, "Allow")
            }
        return listOf(reject, allow)
    }

    // Opens the app at `url`, rewritten to this build's own scheme; without one, opens the app where it was.
    fun open(
        tag: String,
        url: String?,
    ): PendingIntent {
        val link = url?.let(::ownLink)
        val intent =
            if (link != null) {
                Intent(Intent.ACTION_VIEW, link).setPackage(context.packageName)
            } else {
                context.packageManager.getLaunchIntentForPackage(context.packageName) ?: Intent()
            }
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return PendingIntent.getActivity(
            context,
            tag.hashCode(),
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    private fun ownLink(url: String): Uri? {
        val path = url.removePrefix(HOST_SCHEME).takeIf { it != url && it.startsWith("device/") } ?: return null
        return Uri.parse("${AppConfig.urlScheme}://$path")
    }

    private fun intent(answer: CardAnswer): Intent =
        Intent(context, AnswerReceiver::class.java).apply {
            action = AnswerReceiver.ACTION
            data = Uri.parse(answerData(answer.tag, answer.option ?: WORDS))
            putExtra(AnswerReceiver.ANSWER, answer.encoded())
        }

    private fun answer(
        answer: CardAnswer,
        title: String,
        locked: Boolean,
    ): NotificationCompat.Action {
        val pending =
            PendingIntent.getBroadcast(
                context,
                0,
                intent(answer),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        return NotificationCompat.Action
            .Builder(0, title, pending)
            .setAuthenticationRequired(locked)
            .setShowsUserInterface(false)
            .build()
    }

    // Something else…: a field on the card for the person's own answer to the call.
    private fun reply(card: NotificationCard): NotificationCompat.Action {
        val input = RemoteInput.Builder(AnswerReceiver.WORDS).setLabel(REPLY).build()
        // The system adds the reply's words to the intent, so it must stay mutable.
        val pending =
            PendingIntent.getBroadcast(
                context,
                0,
                intent(CardAnswer.call(card, null)),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
            )
        return NotificationCompat.Action
            .Builder(0, SOMETHING_ELSE, pending)
            .addRemoteInput(input)
            .setAllowGeneratedReplies(false)
            .setAuthenticationRequired(true)
            .setShowsUserInterface(false)
            .build()
    }

    private fun opens(
        card: NotificationCard,
        title: String,
    ): NotificationCompat.Action = NotificationCompat.Action.Builder(0, title, open(card.collapseId, card.url)).build()

    companion object {
        private const val HOST_SCHEME = "sikemux://"
        private const val WORDS = "words"

        // The words on a call's reply button and field, as `shared/calls/words.ts` holds them.
        private const val SOMETHING_ELSE = "Something else…"
        private const val REPLY = "Reply"

        // Android tells pending intents apart by their data, not their extras, so each card's answer gets its own.
        fun answerData(
            tag: String,
            option: String,
        ): String = "sikemux-answer:${URLEncoder.encode(tag, "UTF-8")}/${URLEncoder.encode(option, "UTF-8")}"
    }
}

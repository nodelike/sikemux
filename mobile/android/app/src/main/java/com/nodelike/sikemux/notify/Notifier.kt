package com.nodelike.sikemux.notify

import android.Manifest
import android.app.NotificationManager
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.os.Build
import android.os.Bundle
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.TypefaceSpan
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.nodelike.sikemux.R
import com.nodelike.sikemux.core.NotificationCard
import android.app.NotificationChannel as SystemChannel

// A card showing now that came from a host, as the app reconciles them with what hosts still ask.
data class ShownCard(
    val tag: String,
    val host: String,
    val agent: String?,
    val request: String?,
    val call: String?,
)

// Posts and removes the cards hosts send, each tagged by its collapse id so a later push can replace or clear it.
class Notifier(
    private val context: Context,
) {
    private val manager = NotificationManagerCompat.from(context)
    private val actions = CardActions(context)

    fun ensureChannels() {
        val system = context.getSystemService(NotificationManager::class.java) ?: return
        system.createNotificationChannels(
            listOf(
                SystemChannel(NEEDS_YOU, "Agents that need you", NotificationManager.IMPORTANCE_HIGH),
                SystemChannel(FINISHED, "Finished work", NotificationManager.IMPORTANCE_DEFAULT),
                SystemChannel(PROBLEMS, "Problems", NotificationManager.IMPORTANCE_DEFAULT),
                SystemChannel(AT_WORK, "Agents at work", NotificationManager.IMPORTANCE_LOW),
            ),
        )
    }

    // A card past its life shows nothing: it would be gone by now, and its request can no longer be answered.
    fun show(card: NotificationCard) {
        val left = card.timeLeft(System.currentTimeMillis()) ?: return
        val builder =
            base(channel(card.channel?.wire))
                .setContentTitle(card.title)
                .setContentText(card.detail ?: card.body)
                .setStyle(NotificationCompat.BigTextStyle().bigText(text(card)))
                .setWhen(card.at)
                .setShowWhen(true)
                .setGroup(card.thread)
                .setContentIntent(actions.open(card.collapseId, card.url))
                .setExtras(extras(card))
                .setTimeoutAfter(left)
        actions.of(card).forEach(builder::addAction)
        post(card.collapseId, builder)
    }

    // What shows when a push cannot be read: it says only that something needs the person, and opens the app.
    fun showGeneric(tag: String) =
        post(
            tag,
            base(NEEDS_YOU)
                .setContentTitle("Sikemux")
                .setContentText("An agent on your computer needs you")
                .setContentIntent(actions.open(tag, null)),
        )

    // Replaces a card while its answer is on the way, or with how it went.
    fun showAnswer(
        answer: CardAnswer,
        title: String,
        text: String?,
        state: Answer,
    ) {
        val builder =
            base(NEEDS_YOU)
                .setContentTitle(title)
                .setSilent(true)
                .setOngoing(state == Answer.SENDING)
                .setContentIntent(actions.open(answer.tag, answer.url))
        text?.let(builder::setContentText)
        when (state) {
            Answer.SENDING -> builder.setTimeoutAfter(SENDING_MS)
            Answer.DONE -> builder.setTimeoutAfter(SETTLED_MS)
            Answer.FAILED -> Unit
        }
        post(answer.tag, builder)
    }

    enum class Answer { SENDING, DONE, FAILED }

    fun cancel(tag: String) = manager.cancel(tag, ID)

    fun cancelAll() = manager.cancelAll()

    fun shown(): List<ShownCard> {
        val system = context.getSystemService(NotificationManager::class.java) ?: return emptyList()
        return system.activeNotifications.mapNotNull { active ->
            val extras = active.notification.extras
            val host = extras.getString(EXTRA_HOST)
            if (active.id != ID || host == null || active.tag == null) return@mapNotNull null
            ShownCard(
                tag = active.tag,
                host = host,
                agent = extras.getString(EXTRA_AGENT),
                request = extras.getString(EXTRA_REQUEST),
                call = extras.getString(EXTRA_CALL),
            )
        }
    }

    // The agents at work across hosts, held in the shade until none works or needs the person.
    fun showAgents(
        title: String,
        text: String?,
        url: String?,
    ) {
        val builder =
            NotificationCompat
                .Builder(context, AT_WORK)
                .setSmallIcon(R.drawable.ic_launcher_monochrome)
                .setColor(ContextCompat.getColor(context, R.color.notification_accent))
                .setOngoing(true)
                .setSilent(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setCategory(NotificationCompat.CATEGORY_PROGRESS)
                .setContentTitle(title)
                .setContentText(text)
                .setProgress(0, 0, true)
                .setContentIntent(actions.open(AT_WORK, url))
        post(AT_WORK, builder, AGENTS_ID)
    }

    fun cancelAgents() = manager.cancel(AT_WORK, AGENTS_ID)

    private fun base(channel: String): NotificationCompat.Builder =
        NotificationCompat
            .Builder(context, channel)
            .setSmallIcon(R.drawable.ic_launcher_monochrome)
            .setColor(ContextCompat.getColor(context, R.color.notification_accent))
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setOnlyAlertOnce(true)

    private fun post(
        tag: String,
        builder: NotificationCompat.Builder,
        id: Int = ID,
    ) {
        ensureChannels()
        if (!allowed(context)) return
        manager.notify(tag, id, builder.build())
    }

    private fun text(card: NotificationCard): CharSequence {
        val detail = card.detail ?: return card.body
        return SpannableStringBuilder(detail).apply {
            setSpan(TypefaceSpan(Typeface.MONOSPACE), 0, detail.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            append('\n')
            append(card.body)
        }
    }

    private fun extras(card: NotificationCard) =
        Bundle().apply {
            putString(EXTRA_HOST, card.hostKey)
            putString(EXTRA_AGENT, card.agentId)
            card.requestId?.let { putString(EXTRA_REQUEST, it) }
            card.callId?.let { putString(EXTRA_CALL, it) }
        }

    companion object {
        const val NEEDS_YOU = "needs-you"
        const val FINISHED = "finished"
        const val PROBLEMS = "problems"
        const val ID = 7
        const val SETTLED_MS = 4_000L

        // Longer than the answer's own time limit, so a card left saying it is sending goes when the app died sending it.
        const val SENDING_MS = AnswerWorker.TIMEOUT_MS + 5_000L
        private const val AT_WORK = "at-work"
        private const val AGENTS_ID = 8
        private const val EXTRA_HOST = "sikemux.host"
        private const val EXTRA_AGENT = "sikemux.agent"
        private const val EXTRA_REQUEST = "sikemux.request"
        private const val EXTRA_CALL = "sikemux.call"
        private val CHANNELS = setOf(NEEDS_YOU, FINISHED, PROBLEMS)

        // A channel this app does not make would drop the card, so it goes where the person is asked for.
        fun channel(name: String?): String = name?.takeIf { it in CHANNELS } ?: NEEDS_YOU

        fun allowed(context: Context): Boolean =
            NotificationManagerCompat.from(context).areNotificationsEnabled() &&
                (
                    Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
                        PackageManager.PERMISSION_GRANTED
                )
    }
}

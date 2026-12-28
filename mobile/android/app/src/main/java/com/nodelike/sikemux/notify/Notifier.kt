package com.nodelike.sikemux.notify

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.TypefaceSpan
import androidx.annotation.RequiresApi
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
        // Promoted Live Updates require IMPORTANCE_DEFAULT or higher; silence the channel so updates never buzz.
        val liveAgents =
            SystemChannel(LIVE_AGENTS, "Agents at work", NotificationManager.IMPORTANCE_DEFAULT).apply {
                setSound(null, null)
                enableVibration(false)
                enableLights(false)
                setShowBadge(false)
                lockscreenVisibility = Notification.VISIBILITY_PUBLIC
            }
        system.createNotificationChannels(
            listOf(
                SystemChannel(NEEDS_YOU, "Agents that need you", NotificationManager.IMPORTANCE_HIGH),
                SystemChannel(FINISHED, "Finished work", NotificationManager.IMPORTANCE_DEFAULT),
                SystemChannel(PROBLEMS, "Problems", NotificationManager.IMPORTANCE_DEFAULT),
                liveAgents,
            ),
        )
        system.deleteNotificationChannel(LEGACY_AT_WORK)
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
                .setContentText("An agent on your host needs you")
                .setContentIntent(actions.open(tag, null)),
        )

    // Displays a server-originated alert (such as an offline push reminder) received while the app is in foreground.
    fun showAlert(
        tag: String,
        title: String,
        body: String,
    ) {
        val builder =
            base(NEEDS_YOU)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(NotificationCompat.BigTextStyle().bigText(body))
                .setContentIntent(actions.open(tag, null))
        post(tag, builder)
    }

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

    fun syncAgents(
        state: LiveAgentsState?,
        repost: Boolean = false,
    ) {
        if (state == null) cancelAgents() else showAgents(state, repost)
    }

    fun showAgents(
        state: LiveAgentsState,
        repost: Boolean = false,
    ) {
        ensureChannels()
        if (!allowed(context)) return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA) {
            val system = context.getSystemService(NotificationManager::class.java) ?: return
            if (repost || needsPromotionRepost(system)) {
                system.cancel(LIVE_AGENTS, AGENTS_ID)
            }
            system.notify(LIVE_AGENTS, AGENTS_ID, buildPromotedAgents(state))
            return
        }
        val builder =
            NotificationCompat
                .Builder(context, LIVE_AGENTS)
                .setSmallIcon(R.drawable.ic_stat_sikemux)
                .setLargeIcon(BrandNotificationIcon.bitmap(context))
                .setColor(accentColor(state))
                .setOngoing(true)
                .setSilent(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(true)
                .setWhen(state.updatedAt)
                .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                .setCategory(NotificationCompat.CATEGORY_PROGRESS)
                .setContentTitle(state.title)
                .setContentText(state.text)
                .setTimeoutAfter(AGENTS_LIFE_MS)
                .setContentIntent(actions.open(LIVE_AGENTS, state.url))
                .addAction(
                    NotificationCompat.Action
                        .Builder(0, state.actionLabel, actions.open(LIVE_AGENTS_ACTION, state.actionUrl))
                        .build(),
                )
        state.subText?.let(builder::setSubText)
        if (state.needed == 0) {
            builder.setProgress(0, 0, true)
        }
        manager.notify(LIVE_AGENTS, AGENTS_ID, builder.build())
    }

    @RequiresApi(Build.VERSION_CODES.BAKLAVA)
    private fun needsPromotionRepost(system: NotificationManager): Boolean {
        if (!system.canPostPromotedNotifications()) return false
        val existing =
            system.activeNotifications.firstOrNull { it.tag == LIVE_AGENTS && it.id == AGENTS_ID }
                ?: return false
        return (existing.notification.flags and Notification.FLAG_PROMOTED_ONGOING) == 0
    }

    @RequiresApi(Build.VERSION_CODES.BAKLAVA)
    private fun buildPromotedAgents(state: LiveAgentsState): Notification {
        val extras = Bundle().apply { putBoolean(EXTRA_REQUEST_PROMOTED_ONGOING, true) }
        val action =
            Notification.Action
                .Builder(null, state.actionLabel, actions.open(LIVE_AGENTS_ACTION, state.actionUrl))
                .build()
        val builder =
            Notification
                .Builder(context, LIVE_AGENTS)
                .setSmallIcon(R.drawable.ic_stat_sikemux)
                .setLargeIcon(BrandNotificationIcon.icon(context))
                .setColor(accentColor(state))
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(true)
                .setWhen(state.updatedAt)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setCategory(Notification.CATEGORY_PROGRESS)
                .setContentTitle(state.title)
                .setContentText(state.text)
                .setShortCriticalText(state.shortText)
                .setStyle(progressStyle(state))
                .setTimeoutAfter(AGENTS_LIFE_MS)
                .setContentIntent(actions.open(LIVE_AGENTS, state.url))
                .addAction(action)
                .addExtras(extras)
        state.subText?.let(builder::setSubText)
        return builder.build()
    }

    private fun accentColor(state: LiveAgentsState): Int = if (state.needed > 0) WARN_COLOR else ACCENT_COLOR

    @RequiresApi(Build.VERSION_CODES.BAKLAVA)
    private fun progressStyle(state: LiveAgentsState): Notification.ProgressStyle =
        Notification.ProgressStyle().apply {
            when {
                state.needed > 0 -> {
                    val needLength = state.needed * PROGRESS_SCALE
                    addProgressSegment(Notification.ProgressStyle.Segment(needLength).setColor(WARN_COLOR))
                    if (state.working > 0) {
                        val workLength = state.working * PROGRESS_SCALE
                        addProgressSegment(Notification.ProgressStyle.Segment(workLength).setColor(ACCENT_COLOR))
                    }
                    setStyledByProgress(false)
                    setProgress(needLength)
                }
                state.working > 0 -> {
                    addProgressSegment(Notification.ProgressStyle.Segment(PROGRESS_SCALE).setColor(ACCENT_COLOR))
                    setProgressIndeterminate(true)
                }
                else -> {
                    addProgressSegment(Notification.ProgressStyle.Segment(PROGRESS_SCALE).setColor(DONE_COLOR))
                    setStyledByProgress(true)
                    setProgress(PROGRESS_SCALE)
                }
            }
        }

    fun cancelAgents() {
        manager.cancel(LIVE_AGENTS, AGENTS_ID)
        manager.cancel(LEGACY_AT_WORK, AGENTS_ID)
    }

    private fun base(channel: String): NotificationCompat.Builder =
        NotificationCompat
            .Builder(context, channel)
            .setSmallIcon(R.drawable.ic_stat_sikemux)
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
        const val LIVE_AGENTS = "live-agents"
        private const val LIVE_AGENTS_ACTION = "live-agents-action"
        private const val LEGACY_AT_WORK = "at-work"
        private const val AGENTS_ID = 8
        private const val AGENTS_LIFE_MS = 15L * 60_000L
        private const val PROGRESS_SCALE = 10
        private const val ACCENT_COLOR = 0xFFA277FF.toInt()
        private const val WARN_COLOR = 0xFFFBBF24.toInt()
        private const val DONE_COLOR = 0xFF34D399.toInt()
        private const val EXTRA_REQUEST_PROMOTED_ONGOING = "android.requestPromotedOngoing"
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

        fun canPostPromoted(context: Context): Boolean {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.BAKLAVA) return true
            val system = context.getSystemService(NotificationManager::class.java) ?: return false
            return system.canPostPromotedNotifications()
        }

        fun promotedSettingsIntent(packageName: String): Intent {
            val action =
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA) {
                    Settings.ACTION_APP_NOTIFICATION_PROMOTION_SETTINGS
                } else {
                    Settings.ACTION_APP_NOTIFICATION_SETTINGS
                }
            return Intent(action)
                .putExtra(Settings.EXTRA_APP_PACKAGE, packageName)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
    }
}

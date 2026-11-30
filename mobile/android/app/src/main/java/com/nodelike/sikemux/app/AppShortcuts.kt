package com.nodelike.sikemux.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.R
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.TurnPhase

internal object AppShortcuts {
    private const val MAX_CHAT_SHORTCUTS = 3
    private const val SHORT_LABEL_MAX = 24
    private const val LONG_LABEL_MAX = 48

    fun publish(
        context: Context,
        viewsByCore: Map<String, DeviceView>,
    ) {
        val scheme = BuildConfig.URL_SCHEME
        val appIcon = IconCompat.createWithResource(context, R.mipmap.ic_launcher)
        val shortcuts = mutableListOf<ShortcutInfoCompat>()

        shortcuts +=
            ShortcutInfoCompat.Builder(context, "new_chat")
                .setShortLabel("New chat")
                .setLongLabel("Start a new chat")
                .setIcon(appIcon)
                .setIntent(viewIntent(context, "$scheme://new-chat"))
                .build()

        val recentChats =
            viewsByCore.entries
                .flatMap { (core, view) ->
                    view.inbox.agents
                        .filter { it.settledAt == null }
                        .map { agent ->
                            val priority =
                                when (agent.turn?.state) {
                                    TurnPhase.NEEDS_YOU -> 3
                                    TurnPhase.WORKING -> 2
                                    TurnPhase.WAITING -> 1
                                    else -> 0
                                }
                            Triple(core, agent, priority)
                        }
                }
                .sortedWith(compareByDescending<Triple<String, *, Int>> { it.third })
                .take(MAX_CHAT_SHORTCUTS)

        for ((core, agent, _) in recentChats) {
            val rawLabel = agent.name?.let { "@$it" } ?: agent.title.ifBlank { "Agent" }
            val shortLabel = rawLabel.take(SHORT_LABEL_MAX)
            val longLabel = (agent.title.ifBlank { rawLabel }).take(LONG_LABEL_MAX)
            val id = "chat_${core.take(8)}_${agent.agentId.take(24)}"
            shortcuts +=
                ShortcutInfoCompat.Builder(context, id)
                    .setShortLabel(shortLabel)
                    .setLongLabel(longLabel)
                    .setIcon(appIcon)
                    .setIntent(viewIntent(context, "$scheme://device/$core/chat/${Uri.encode(agent.agentId)}"))
                    .build()
        }

        runCatching { ShortcutManagerCompat.setDynamicShortcuts(context, shortcuts) }
    }

    fun clear(context: Context) {
        runCatching { ShortcutManagerCompat.removeAllDynamicShortcuts(context) }
    }

    private fun viewIntent(
        context: Context,
        url: String,
    ): Intent =
        Intent(Intent.ACTION_VIEW, Uri.parse(url))
            .setClass(context, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
}

package com.nodelike.sikemux.notify

import android.content.Context
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.NotifyWhen

/** Turns notifications on and off across the system, every connected host and the account server. */
@Stable
class NotifySwitch(
    private val context: Context,
    private val hub: Hub,
    private val hooks: NotifyHooks,
    private val prefs: NotifyPrefsStore,
    private val pushTokens: PushTokens,
) {
    /** Called once the system answered the permission request; answers whether notifications can show. */
    suspend fun turnOn(): Boolean {
        prefs.choose(NotifyChoice.ON)
        if (!Notifier.allowed(context)) return false
        Notifier(context).ensureChannels()
        pushTokens.syncSoon()
        shareAll()
        return true
    }

    suspend fun turnOff() {
        prefs.choose(NotifyChoice.OFF)
        hooks.clearLiveAgents()
        hub.openConnections().forEach { (core, connection) -> hooks.withdraw(core, connection) }
        Notifier(context).cancelAll()
        try {
            pushTokens.stop()
        } catch (_: AccountProblem) {
        }
    }

    /** Sends every connected host the prefs again, after the person changed them. */
    suspend fun shareAll() {
        if (prefs.prefs.value.`when` == NotifyWhen.OFF) {
            hooks.clearLiveAgents()
        }
        hub.openConnections().forEach { (core, connection) -> hooks.share(core, connection) }
    }
}

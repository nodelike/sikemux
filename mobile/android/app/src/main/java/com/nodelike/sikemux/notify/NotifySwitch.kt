package com.nodelike.sikemux.notify

import android.content.Context
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.Hub

/** Turns notifications on and off across the system, every connected host and the account server. */
@Stable
class NotifySwitch(
    private val context: Context,
    private val hub: Hub,
    private val hooks: NotifyHooks,
    private val prefs: NotifyPrefsStore,
    private val pushTokens: PushTokens,
) {
    fun adoptSystemPermissionIfUnset(): Boolean {
        if (prefs.choice.value != NotifyChoice.UNSET || !Notifier.allowed(context)) return false
        prefs.choose(NotifyChoice.ON)
        return true
    }

    suspend fun syncWithSystem() {
        if (adoptSystemPermissionIfUnset()) {
            turnOn()
            return
        }
        if (prefs.choice.value == NotifyChoice.ON && Notifier.allowed(context)) {
            Notifier(context).ensureChannels()
            pushTokens.syncSoon()
            hooks.syncLiveAgents(currentViews())
        }
    }

    /** Called once the system answered the permission request; answers whether notifications can show. */
    suspend fun turnOn(): Boolean {
        prefs.choose(NotifyChoice.ON)
        if (!Notifier.allowed(context)) return false
        Notifier(context).ensureChannels()
        pushTokens.syncSoon()
        shareAll(repost = true)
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
    suspend fun shareAll(repost: Boolean = false) {
        hooks.syncLiveAgents(currentViews(), repost = repost)
        hub.openConnections().forEach { (core, connection) -> hooks.share(core, connection) }
    }

    private fun currentViews(): Map<String, DeviceView> =
        hub.snapshots.value.mapNotNull { (core, snapshot) -> snapshot.view?.let { core to it } }.toMap()
}

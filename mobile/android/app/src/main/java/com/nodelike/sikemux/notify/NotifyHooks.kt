package com.nodelike.sikemux.notify

import android.content.Context
import com.nodelike.sikemux.asks.waiting
import com.nodelike.sikemux.core.ActivityParams
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HubHooks
import com.nodelike.sikemux.core.NotifyWhen
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.call
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.MobileException

/** How giving a host this phone's notification key went. */
enum class KeyShare { SHARED, OFF, HOST_TOO_OLD, FAILED }

/** Shares the notification key with each host as it connects, and takes down the cards a host's view shows are settled. */
class NotifyHooks(
    private val context: Context,
    private val prefs: NotifyPrefsStore,
    private val scope: CoroutineScope,
) : HubHooks {
    private val notifier = Notifier(context)
    private val keys = NotifyKeys(context)
    private val liveAgents = LiveAgents(context)
    private val pendingSeen = mutableMapOf<String, Set<String>>()
    private val openCallsSeen = mutableMapOf<String, Set<String>>()
    private val sharedState = MutableStateFlow<Map<String, KeyShare>>(emptyMap())

    val shared: StateFlow<Map<String, KeyShare>> = sharedState.asStateFlow()

    override fun onHostOpened(
        core: String,
        connection: ConnectionInterface,
    ) {
        scope.launch { share(core, connection) }
    }

    override fun onViewReceived(
        core: String,
        view: DeviceView,
        fresh: Boolean,
    ) {
        view.inbox.glance?.let { glance ->
            if (prefs.choice.value == NotifyChoice.ON &&
                prefs.prefs.value.`when` != NotifyWhen.OFF &&
                Notifier.allowed(context)
            ) {
                notifier.syncAgents(liveAgents.update(core, glance))
            }
        }
        val pending = view.attentions.map { it.id }.toSet()
        val openCalls = view.calls.orEmpty().filter { it.waiting }.map { it.id }.toSet()
        val unchanged =
            synchronized(this) {
                val before = pendingSeen.put(core, pending) to openCallsSeen.put(core, openCalls)
                before.first?.let(pending::containsAll) == true && before.second?.let(openCalls::containsAll) == true
            }
        if (!fresh && unchanged) return
        notifier.shown().filter { settled(it, core, pending, openCalls) }.forEach { notifier.cancel(it.tag) }
    }

    override fun onDevicesReloaded(devices: List<PairedDevice>) {
        liveAgents.rememberHosts(devices)
    }

    override fun onHostForgotten(core: String) {
        keys.remove(core)
        dismissHost(core)
        notifier.syncAgents(liveAgents.remove(core))
        sharedState.update { it - core }
    }

    fun syncLiveAgents(
        views: Map<String, DeviceView>,
        repost: Boolean = false,
    ) {
        if (prefs.choice.value != NotifyChoice.ON ||
            prefs.prefs.value.`when` == NotifyWhen.OFF ||
            !Notifier.allowed(context)
        ) {
            clearLiveAgents()
            return
        }
        views.forEach { (core, view) ->
            view.inbox.glance?.let { glance -> liveAgents.update(core, glance) }
        }
        notifier.syncAgents(liveAgents.current(), repost = repost)
    }

    fun clearLiveAgents() {
        liveAgents.clear()
        notifier.cancelAgents()
    }

    /** Takes down the cards about one agent once the person is looking at it. */
    fun dismissFor(
        host: String,
        agent: String,
    ) = notifier.shown().filter { it.host == host && it.agent == agent }.forEach { notifier.cancel(it.tag) }

    fun dismissHost(host: String) = notifier.shown().filter { it.host == host }.forEach { notifier.cancel(it.tag) }

    suspend fun share(
        core: String,
        connection: ConnectionInterface,
    ): KeyShare {
        val result =
            if (prefs.choice.value != NotifyChoice.ON) {
                KeyShare.OFF
            } else {
                val key = keys.forHost(core)
                try {
                    withTimeoutOrNull(ANSWER_MS) {
                        connection.setNotifications(key.keyId.toUInt(), key.key, prefs.json())
                    }?.let {
                        val liveEnabled = prefs.prefs.value.`when` != NotifyWhen.OFF
                        withTimeoutOrNull(ANSWER_MS) {
                            runCatching {
                                connection.call(PhoneCall.LiveActivity, ActivityParams(enabled = liveEnabled))
                            }
                        }
                        KeyShare.SHARED
                    } ?: KeyShare.HOST_TOO_OLD
                } catch (_: MobileException) {
                    KeyShare.FAILED
                }
            }
        sharedState.update { it + (core to result) }
        return result
    }

    /** Asks a host to stop notifying this phone, and forgets the key it had. */
    suspend fun withdraw(
        core: String,
        connection: ConnectionInterface,
    ) {
        keys.remove(core)
        notifier.syncAgents(liveAgents.remove(core))
        runCatching {
            connection.call(PhoneCall.LiveActivity, ActivityParams(enabled = false))
        }
        try {
            connection.clearNotifications()
        } catch (_: MobileException) {
        }
        sharedState.update { it + (core to KeyShare.OFF) }
    }

    companion object {
        /** A host older than notifications never answers, so its silence means it needs an update. */
        const val ANSWER_MS = 10_000L

        fun settled(
            card: ShownCard,
            host: String,
            pending: Set<String>,
            openCalls: Set<String>,
        ): Boolean {
            if (card.host != host) return false
            card.request?.let { return it !in pending }
            card.call?.let { return it !in openCalls }
            return false
        }
    }
}

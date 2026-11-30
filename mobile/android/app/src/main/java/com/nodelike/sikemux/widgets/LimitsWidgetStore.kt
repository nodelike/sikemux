package com.nodelike.sikemux.widgets

import android.content.Context
import com.nodelike.sikemux.core.AccountUsage
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.call
import uniffi.sikemux_mobile.MobileException

/** Reads each connected host's plan limits now and then, and keeps the home screen widget up to date. */
class LimitsWidgetStore(
    private val context: Context,
    private val hub: Hub,
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    private val usages = mutableMapOf<String, List<AccountUsage>>()
    private val readAt = mutableMapOf<String, Long>()
    private var shown: List<Limit>? = null

    suspend fun refresh() {
        val now = clockMs()
        hub.openConnections().forEach { (core, connection) ->
            if (now - (readAt[core] ?: 0) < EVERY_MS) return@forEach
            readAt[core] = now
            try {
                usages[core] = connection.call(PhoneCall.AgentUsages)
            } catch (_: HostCallError) {
            } catch (_: MobileException) {
            }
        }
        val lines = Limit.of(usages.values, now)
        if (lines.isNotEmpty() && lines != shown) {
            shown = lines
            LimitsWidget.save(context, lines)
        }
    }

    fun forget() {
        usages.clear()
        readAt.clear()
        shown = null
        LimitsWidget.save(context, emptyList())
    }

    companion object {
        const val EVERY_MS = 5 * 60_000L
    }
}

package com.nodelike.sikemux.widgets

import android.content.Context
import com.nodelike.sikemux.core.AccountUsage

/** Keeps the home screen limits widget in sync with readings from the shared LimitsStore. */
class LimitsWidgetStore(
    private val context: Context,
) {
    private var shown: List<Limit>? = null

    fun sync(
        usagesByHost: Map<String, List<AccountUsage>>,
        nowMs: Long,
    ) {
        val lines = Limit.of(usagesByHost.values, nowMs)
        if (lines.isNotEmpty() && lines != shown) {
            shown = lines
            LimitsWidget.save(context, lines)
        } else if (usagesByHost.isEmpty() && shown != null) {
            shown = null
            LimitsWidget.save(context, emptyList())
        }
    }

    fun forget() {
        shown = null
        LimitsWidget.save(context, emptyList())
    }
}

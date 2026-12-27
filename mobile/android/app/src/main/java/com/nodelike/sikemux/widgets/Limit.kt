package com.nodelike.sikemux.widgets

import com.nodelike.sikemux.core.AccountUsage
import com.nodelike.sikemux.core.UsageResetAt
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.core.maskedEmail
import kotlinx.serialization.Serializable
import java.time.Instant
import java.time.format.DateTimeParseException

/** One window of one account's plan, as the widget draws it. */
@Serializable
data class Limit(
    val label: String,
    val used: Double,
    val resets: String,
) {
    /** Past this share the bar turns amber, as the Mac's ruler does. */
    val warn: Boolean get() = used >= WARN_AT

    val share: Int get() = used.coerceIn(0.0, FULL).toInt()

    val usedText: String get() = "${used.toInt()}%"

    companion object {
        private const val WARN_AT = 80.0
        private const val FULL = 100.0
        private const val MS_PER_SECOND = 1_000L

        /** Every signed-in account's windows once, however many hosts share it, from the newest reading. */
        fun of(
            usages: Collection<List<AccountUsage>>,
            nowMs: Long,
        ): List<Limit> {
            val newest = mutableMapOf<String, AccountUsage>()
            usages.flatten().filter { it.signedIn && it.usage != null }.forEach { account ->
                val key = "${account.provider}/${account.label}"
                if ((account.readAt ?: 0) >= (newest[key]?.readAt ?: -1)) newest[key] = account
            }
            return newest.values
                .sortedWith(compareBy<AccountUsage> { it.provider }.thenBy { it.label })
                .flatMap { account ->
                    val name = account.label.split(' ').joinToString(" ") { if ("@" in it) maskedEmail(it) else it }
                    account.usage?.windows.orEmpty().map { window ->
                        val place = window.scope?.let { "${window.label} · $it" } ?: window.label
                        Limit(
                            label = "$name · $place",
                            used = window.usedPercent,
                            resets =
                                resetsAtMs(
                                    window.resetsAt,
                                )?.let { formatAgeShort(atMs = nowMs, nowMs = it) }.orEmpty(),
                        )
                    }
                }
        }

        fun resetsAtMs(at: UsageResetAt?): Long? =
            when (at) {
                null -> null
                is UsageResetAt.Unix -> at.value * MS_PER_SECOND
                is UsageResetAt.Iso ->
                    try {
                        Instant.parse(at.value).toEpochMilli()
                    } catch (_: DateTimeParseException) {
                        null
                    }
            }
    }
}

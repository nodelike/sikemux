package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.ceil
import kotlin.math.max
import kotlin.math.roundToInt

const val LIMIT_WARN_PERCENT = 70.0
const val LIMIT_DANGER_PERCENT = 90.0
const val LIMIT_STALE_MS = 15 * 60_000L

private const val MINUTE_MS = 60_000L
private const val HOUR_MINUTES = 60L
private const val DAY_MINUTES = 24L * HOUR_MINUTES
private const val FIVE_HOUR_MINUTES = 300L
private const val WEEK_MINUTES = 10_080L
private const val MONTH_MINUTES = 43_200L

@Immutable
enum class LimitSignal {
    Calm,
    Warn,
    Danger,
}

@Immutable
data class ResetFeedback(
    val key: String,
    val message: String,
    val isError: Boolean = false,
)

@Immutable
data class LimitsState(
    val byHost: Map<String, List<AccountUsage>> = emptyMap(),
    val readAtByHost: Map<String, Long> = emptyMap(),
    val refreshing: Boolean = false,
    val resettingKey: String? = null,
    val feedback: ResetFeedback? = null,
    val problem: String? = null,
) {
    fun latestReadAtMs(coreFilter: String? = null): Long? {
        val entries =
            if (coreFilter != null) {
                listOfNotNull(readAtByHost[coreFilter])
            } else {
                readAtByHost.values.toList()
            }
        val usageReadAt =
            if (coreFilter != null) {
                byHost[coreFilter].orEmpty().mapNotNull { it.readAt }
            } else {
                byHost.values.flatten().mapNotNull { it.readAt }
            }
        return (entries + usageReadAt).maxOrNull()
    }

    fun tightestActivePercent(
        nowMs: Long,
        coreFilter: String? = null,
    ): Double? {
        val accounts =
            if (coreFilter != null) {
                byHost[coreFilter].orEmpty()
            } else {
                byHost.values.flatten()
            }
        var maxUsed: Double? = null
        for (account in accounts) {
            if (!account.signedIn) continue
            val stale = isUsageStale(account, nowMs)
            for (window in account.usage?.windows.orEmpty()) {
                val used = effectiveUsedPercent(window, nowMs, stale)
                val current = maxUsed
                if (current == null || used > current) {
                    maxUsed = used
                }
            }
        }
        return maxUsed
    }

    fun signalAt(
        nowMs: Long,
        coreFilter: String? = null,
    ): LimitSignal = limitSignalFor(tightestActivePercent(nowMs, coreFilter) ?: 0.0)
}

@Immutable
data class LimitWindowDisplay(
    val label: String,
    val usedPercent: Double,
    val resetsAtMs: Long?,
    val pastReset: Boolean,
    val windowMinutes: Long?,
    val scope: String?,
) {
    val roundedPercent: Int
        get() = usedPercent.roundToInt().coerceAtLeast(0)

    val fraction: Float
        get() = (usedPercent / 100.0).toFloat().coerceIn(0f, 1f)

    val signal: LimitSignal
        get() = limitSignalFor(usedPercent)
}

@Immutable
data class HostAccountUsage(
    val core: String,
    val hostName: String,
    val canReset: Boolean,
    val account: AccountUsage,
)

@Immutable
data class HarnessUsageGroup(
    val provider: String,
    val displayName: String,
    val accounts: List<HostAccountUsage>,
)

fun limitSignalFor(usedPercent: Double): LimitSignal =
    when {
        usedPercent >= LIMIT_DANGER_PERCENT -> LimitSignal.Danger
        usedPercent >= LIMIT_WARN_PERCENT -> LimitSignal.Warn
        else -> LimitSignal.Calm
    }

fun isUsageStale(
    account: AccountUsage,
    nowMs: Long,
): Boolean {
    if (!account.problem.isNullOrBlank()) return true
    val readAt = account.readAt ?: return false
    return nowMs - readAt >= LIMIT_STALE_MS
}

fun parseResetAtMs(resetAt: UsageResetAt?): Long? =
    when (resetAt) {
        is UsageResetAt.Unix -> resetAt.value * 1_000L
        is UsageResetAt.Iso ->
            runCatching { Instant.parse(resetAt.value).toEpochMilli() }.getOrNull()
                ?: resetAt.value.toLongOrNull()?.times(1_000L)
        null -> null
    }

fun effectiveUsedPercent(
    window: UsageWindow,
    nowMs: Long,
    stale: Boolean,
): Double {
    val resetsAt = parseResetAtMs(window.resetsAt)
    val pastReset = resetsAt != null && resetsAt <= nowMs
    return if (pastReset && !stale) 0.0 else window.usedPercent.coerceAtLeast(0.0)
}

fun orderedWindows(
    account: AccountUsage,
    nowMs: Long,
): List<LimitWindowDisplay> {
    val windows = account.usage?.windows.orEmpty()
    if (windows.isEmpty()) return emptyList()
    val stale = isUsageStale(account, nowMs)
    return windows
        .sortedWith(
            compareBy<UsageWindow>(
                { if (it.scope.isNullOrBlank()) 0 else 1 },
                { it.scope.orEmpty().lowercase(Locale.US) },
                { it.windowMinutes ?: Long.MAX_VALUE },
                { it.label.lowercase(Locale.US) },
            ),
        )
        .map { window ->
            val resetsAtMs = parseResetAtMs(window.resetsAt)
            val pastReset = resetsAtMs != null && resetsAtMs <= nowMs
            LimitWindowDisplay(
                label = windowDisplayLabel(window),
                usedPercent = effectiveUsedPercent(window, nowMs, stale),
                resetsAtMs = resetsAtMs,
                pastReset = pastReset,
                windowMinutes = window.windowMinutes,
                scope = window.scope,
            )
        }
}

private fun windowDisplayLabel(window: UsageWindow): String {
    val scope = window.scope?.trim()?.takeIf(String::isNotEmpty)?.replace(" and ", " & ")
    val unit =
        when (window.windowMinutes) {
            FIVE_HOUR_MINUTES -> "5h"
            WEEK_MINUTES -> "7d"
            MONTH_MINUTES -> "30d"
            else -> null
        }
    return when {
        scope != null && unit != null -> "$scope · $unit"
        scope != null -> scope
        unit != null -> unit
        window.label.isNotBlank() -> window.label.trim().replace(" and ", " & ")
        else -> "Limit"
    }
}

fun formatResetCountdown(
    resetsAtMs: Long?,
    nowMs: Long,
): String {
    if (resetsAtMs == null) return ""
    val remainingMs = resetsAtMs - nowMs
    if (remainingMs <= 0L) return ""
    val minutes = max(1L, ceil(remainingMs.toDouble() / MINUTE_MS).toLong())
    return when {
        minutes < HOUR_MINUTES -> "${minutes}m"
        minutes < DAY_MINUTES -> {
            val hours = minutes / HOUR_MINUTES
            val remMinutes = minutes % HOUR_MINUTES
            if (remMinutes == 0L) "${hours}h" else "${hours}h ${remMinutes}m"
        }
        else -> {
            val days = minutes / DAY_MINUTES
            val remHours = (minutes % DAY_MINUTES) / HOUR_MINUTES
            if (remHours == 0L) "${days}d" else "${days}d ${remHours}h"
        }
    }
}

private val useByFormatter: DateTimeFormatter =
    DateTimeFormatter.ofPattern("MMM d", Locale.US)

fun formatResetUseBy(useByMs: Long): String =
    runCatching {
        val date = Instant.ofEpochMilli(useByMs).atZone(ZoneId.systemDefault()).toLocalDate()
        "until ${useByFormatter.format(date)}"
    }.getOrDefault("")

fun safeAccountName(
    label: String,
    provider: String,
    index: Int,
    total: Int,
): String {
    val stripped = stripHarnessPrefix(label, provider)
    val looksLikeEmail = stripped.contains("@") && stripped.substringAfter("@").contains(".")
    if (stripped.isEmpty() || looksLikeEmail) {
        return if (total <= 1) harnessDisplayName(provider) else "Account ${index + 1}"
    }
    return stripped
}

fun accountMarbleSeed(account: AccountUsage): String {
    val launcher = account.launcher.trim()
    val colon = launcher.indexOf(':')
    if (colon >= 0 && colon + 1 < launcher.length) {
        val profileId = launcher.substring(colon + 1).trim()
        if (profileId.isNotEmpty()) return profileId
    }
    return account.provider.trim().lowercase(Locale.US).ifEmpty { launcher }
}

private fun stripHarnessPrefix(
    label: String,
    provider: String,
): String {
    val trimmed = label.trim()
    if (trimmed.isEmpty()) return ""
    val prefixes =
        listOf(harnessDisplayName(provider), provider.trim())
            .filter(String::isNotEmpty)
            .distinctBy { it.lowercase(Locale.US) }
    for (prefix in prefixes) {
        if (!trimmed.startsWith(prefix, ignoreCase = true)) continue
        val rest = trimmed.substring(prefix.length)
        if (rest.isEmpty()) return trimmed
        val afterSpace = rest.trimStart()
        val stripped =
            when {
                afterSpace.startsWith("·") || afterSpace.startsWith("•") || afterSpace.startsWith(":") ->
                    afterSpace.drop(1).trimStart()
                rest.startsWith(" - ") || rest.startsWith(" — ") || rest.startsWith(" – ") ->
                    rest.drop(3).trimStart()
                else -> null
            }
        if (stripped != null) return stripped
    }
    return trimmed
}

fun harnessDisplayName(provider: String): String =
    when (provider.trim().lowercase(Locale.US)) {
        "claude" -> "Claude"
        "codex" -> "Codex"
        "antigravity" -> "Antigravity"
        "grok" -> "Grok"
        "gemini" -> "Gemini"
        "cursor" -> "Cursor"
        "opencode" -> "OpenCode"
        "omp" -> "OMP"
        "muse" -> "Muse"
        "pi" -> "Pi"
        else ->
            provider.trim().replaceFirstChar { ch ->
                if (ch.isLowerCase()) ch.titlecase(Locale.US) else ch.toString()
            }.ifBlank { "Agent" }
    }

private val HARNESS_PRIORITY =
    listOf("claude", "antigravity", "codex", "grok", "gemini", "cursor", "opencode", "omp", "muse", "pi")

private fun harnessOrder(provider: String): Int {
    val index = HARNESS_PRIORITY.indexOf(provider.lowercase(Locale.US))
    return if (index >= 0) index else HARNESS_PRIORITY.size
}

fun groupLimitsForDisplay(
    byHost: Map<String, List<AccountUsage>>,
    devices: List<PairedDevice>,
    hostFilter: String?,
): List<HarnessUsageGroup> {
    val devicesByCore = devices.associateBy { it.core }
    val selectedEntries =
        if (hostFilter != null) {
            listOf(hostFilter to byHost[hostFilter].orEmpty())
        } else {
            byHost.entries.map { it.key to it.value }
        }

    val deduped = LinkedHashMap<String, HostAccountUsage>()
    selectedEntries.forEach { (core, accounts) ->
        val device = devicesByCore[core]
        val hostName = device?.name?.takeIf(String::isNotBlank) ?: core.take(8)
        val canReset = device?.access == DeviceAccess.FULL
        accounts.forEach { account ->
            val key =
                if (hostFilter != null) {
                    "$core|${account.provider.lowercase(Locale.US)}|${account.launcher}|${account.label}"
                } else {
                    "${account.provider.lowercase(Locale.US)}|${account.launcher}|${account.label}"
                }
            val candidate = HostAccountUsage(core, hostName, canReset, account)
            val existing = deduped[key]
            val candidateRead = account.readAt ?: -1L
            val existingRead = existing?.account?.readAt ?: -1L
            val preferCandidate =
                existing == null ||
                    candidateRead > existingRead ||
                    (candidateRead == existingRead && canReset && !existing.canReset)
            if (preferCandidate) {
                deduped[key] = candidate
            }
        }
    }

    return deduped.values
        .groupBy { it.account.provider.trim().lowercase(Locale.US) }
        .entries
        .sortedWith(compareBy<Map.Entry<String, List<HostAccountUsage>>>({ harnessOrder(it.key) }, { it.key }))
        .map { (provider, items) ->
            HarnessUsageGroup(
                provider = provider,
                displayName = harnessDisplayName(provider),
                accounts =
                    items.sortedWith(
                        compareByDescending<HostAccountUsage> { it.account.signedIn }
                            .thenByDescending { it.account.next == true }
                            .thenBy { stripHarnessPrefix(it.account.label, provider).lowercase(Locale.US) },
                    ),
            )
        }
}

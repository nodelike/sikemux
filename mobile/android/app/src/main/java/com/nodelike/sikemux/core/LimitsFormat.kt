package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.temporal.ChronoUnit
import java.util.Locale

private const val WARN_PERCENT = 70.0
private const val DANGER_PERCENT = 90.0
private const val STALE_MS = 15 * 60_000L
private const val MINUTE_MS = 60_000L
private const val HOUR_MINUTES = 60L
private const val DAY_MINUTES = 24L * HOUR_MINUTES
private const val WEEK_DAYS = 7L

private val AGENT_ORDER =
    listOf("claude", "antigravity", "codex", "grok", "gemini", "cursor", "opencode", "omp", "muse", "pi")

private val dayFormat = DateTimeFormatter.ofPattern("MMM d", Locale.US)
private val weekdayFormat = DateTimeFormatter.ofPattern("EEE", Locale.US)
private val timeFormat = DateTimeFormatter.ofPattern("h:mm a", Locale.US)

@Immutable
enum class LimitSignal {
    Calm,
    Warn,
    Danger,
}

fun limitSignalFor(usedPercent: Double): LimitSignal =
    when {
        usedPercent >= DANGER_PERCENT -> LimitSignal.Danger
        usedPercent >= WARN_PERCENT -> LimitSignal.Warn
        else -> LimitSignal.Calm
    }

fun isUsageStale(
    account: AccountUsage,
    nowMs: Long,
): Boolean {
    if (!account.problem.isNullOrBlank()) return true
    val readAt = account.readAt ?: return false
    return nowMs - readAt >= STALE_MS
}

fun parseResetAtMs(resetAt: UsageResetAt?): Long? =
    when (resetAt) {
        is UsageResetAt.Unix -> resetAt.value * 1_000L
        is UsageResetAt.Iso ->
            runCatching { Instant.parse(resetAt.value).toEpochMilli() }.getOrNull()
                ?: resetAt.value.toLongOrNull()?.times(1_000L)
        null -> null
    }

/** How long until a limit refills; its date once that is a week or more off. */
fun limitRefillsIn(
    atMs: Long,
    nowMs: Long,
): String {
    val minutes = ((atMs - nowMs + MINUTE_MS - 1) / MINUTE_MS).coerceAtLeast(1L)
    val days = minutes / DAY_MINUTES
    return when {
        minutes < HOUR_MINUTES -> "${minutes}m"
        minutes < DAY_MINUTES -> units(minutes / HOUR_MINUTES, "h", minutes % HOUR_MINUTES, "m")
        days < WEEK_DAYS -> units(days, "d", minutes % DAY_MINUTES / HOUR_MINUTES, "h")
        else -> limitDay(atMs)
    }
}

private fun units(
    big: Long,
    bigUnit: String,
    small: Long,
    smallUnit: String,
): String = if (small == 0L) "$big$bigUnit" else "$big$bigUnit $small$smallUnit"

/** The hour a limit refills by the person's clock. */
fun limitRefillsAt(
    atMs: Long,
    nowMs: Long,
): String {
    val at = Instant.ofEpochMilli(atMs).atZone(ZoneId.systemDefault())
    val time = timeFormat.format(at)
    val days = ChronoUnit.DAYS.between(localDate(nowMs), at.toLocalDate())
    return when {
        days <= 0 -> "today $time"
        days < WEEK_DAYS -> "${weekdayFormat.format(at)} $time"
        else -> "${dayFormat.format(at)}, $time"
    }
}

fun limitDay(atMs: Long): String = dayFormat.format(localDate(atMs))

private fun localDate(atMs: Long): LocalDate = Instant.ofEpochMilli(atMs).atZone(ZoneId.systemDefault()).toLocalDate()

/** [label] without the agent's name in front, which its row already says. */
fun stripAgentName(
    label: String,
    provider: String,
): String {
    val trimmed = label.trim()
    for (name in listOf(agentDisplayName(provider), provider.trim())) {
        if (name.isEmpty() || !trimmed.startsWith(name, ignoreCase = true)) continue
        val rest = trimmed.substring(name.length).trimStart()
        if (rest.isNotEmpty() && rest.first() in "·•:-—–") return rest.drop(1).trim()
    }
    return trimmed
}

fun agentDisplayName(provider: String): String =
    when (val name = provider.trim().lowercase(Locale.US)) {
        "" -> "Agent"
        "opencode" -> "OpenCode"
        "omp" -> "OMP"
        else -> name.replaceFirstChar { it.titlecase(Locale.US) }
    }

/**
 * Every account [cores] report once, from its newest reading, agent by agent in each host's own order.
 * Only the hosts in [resettable] let this phone spend a reset.
 */
fun limitAccounts(
    byHost: Map<String, List<AccountUsage>>,
    cores: Collection<String>,
    resettable: Set<String> = emptySet(),
): List<LimitAccount> {
    val found = LinkedHashMap<String, LimitAccount>()
    for (core in cores) {
        for (usage in byHost[core].orEmpty()) {
            val account = LimitAccount(core = core, canReset = core in resettable, usage = usage)
            val key = "${account.provider}|${usage.launcher}|${usage.label}|${usage.email.orEmpty()}"
            val old = found[key]
            if (old == null || account.replaces(old)) found[key] = account
        }
    }
    return found.values
        .groupBy { it.provider }
        .toSortedMap(compareBy({ agentPlace(it) }, { it }))
        .values
        .flatMap { accounts ->
            val nextKnown = accounts.any { it.usage.next == true }
            accounts.mapIndexed { index, account ->
                account.copy(startsHere = if (nextKnown) account.usage.next == true else index == 0)
            }
        }
}

private fun LimitAccount.replaces(old: LimitAccount): Boolean {
    val mine = usage.readAt ?: -1L
    val theirs = old.usage.readAt ?: -1L
    return mine > theirs || (mine == theirs && canReset && !old.canReset)
}

private fun agentPlace(provider: String): Int =
    AGENT_ORDER.indexOf(provider).let { if (it >= 0) it else AGENT_ORDER.size }

/** How full the fullest session or week is among the accounts new chats start on. */
fun tightestLimit(
    accounts: List<LimitAccount>,
    nowMs: Long,
): Double? =
    accounts
        .filter { it.startsHere && it.hasLimits }
        .flatMap { account -> listOfNotNull(account.session, account.week).map { account.reading(it, nowMs) } }
        .mapNotNull { reading ->
            when (reading) {
                is LimitReading.Used -> reading.percent
                LimitReading.Refilling -> 0.0
                is LimitReading.Old -> null
            }
        }.maxOrNull()

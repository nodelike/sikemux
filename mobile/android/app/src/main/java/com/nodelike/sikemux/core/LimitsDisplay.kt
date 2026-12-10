package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import java.util.Locale

private const val FIVE_HOUR_MINUTES = 300L
private const val WEEK_MINUTES = 10_080L

@Immutable
data class CompactLimitEntry(
    val key: String,
    val provider: String,
    val indexInProvider: Int,
    val totalInProvider: Int,
    val item: HostAccountUsage,
)

fun flattenLimitsForDisplay(groups: List<HarnessUsageGroup>): List<CompactLimitEntry> =
    groups.flatMap { group ->
        val total = group.accounts.size
        group.accounts.mapIndexed { index, item ->
            CompactLimitEntry(
                key = "${item.core}|${group.provider}|${item.account.launcher}|${item.account.label}",
                provider = group.provider,
                indexInProvider = index,
                totalInProvider = total,
                item = item,
            )
        }
    }

fun railLimitWindows(windows: List<LimitWindowDisplay>): List<LimitWindowDisplay> {
    if (windows.isEmpty()) return emptyList()
    val unscoped = windows.filter { it.scope.isNullOrBlank() }
    val session = unscoped.firstOrNull { it.windowMinutes == FIVE_HOUR_MINUTES }
    val week = unscoped.firstOrNull { it.windowMinutes == WEEK_MINUTES }
    val primary = listOfNotNull(session, week)
    return when {
        primary.isNotEmpty() -> primary
        unscoped.isNotEmpty() -> unscoped.take(2)
        else -> listOfNotNull(windows.maxByOrNull { it.usedPercent })
    }
}

fun totalResetsLeft(entries: List<CompactLimitEntry>): Long =
    entries.sumOf { entry ->
        entry.item.account.usage?.resets?.kinds.orEmpty().sumOf { it.left.coerceAtLeast(0L) }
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

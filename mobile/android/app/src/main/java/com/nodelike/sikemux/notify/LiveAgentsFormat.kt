package com.nodelike.sikemux.notify

import com.nodelike.sikemux.core.ActivityProject
import com.nodelike.sikemux.core.ActivityRow

private data class HostEntry(
    val host: String,
    val stored: StoredGlance,
)

private data class FocusTarget(
    val host: String,
    val agentId: String?,
    val callId: String?,
    val name: String?,
    val title: String?,
    val project: String?,
    val askSummary: String?,
)

private const val DOUBLE_DIGIT = 10
private const val SHORT_CAP = 99
private const val MAX_NAMED_AGENTS = 3
private const val MAX_PROJECTS = 2
private const val MAX_TITLE_TASK = 38
private const val MAX_BODY_CHARS = 72

internal fun aggregateLiveAgents(
    entries: List<Pair<String, StoredGlance>>,
    names: Map<String, String>,
): LiveAgentsState? {
    if (entries.isEmpty()) return null
    val ordered =
        entries
            .map { (host, stored) -> HostEntry(host, stored) }
            .sortedWith(
                compareByDescending<HostEntry> { it.stored.glance.needed }
                    .thenByDescending { it.stored.at },
            )
    val needed = ordered.sumOf { it.stored.glance.needed }.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
    val working = ordered.sumOf { it.stored.glance.working }.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
    val done = ordered.sumOf { it.stored.glance.done }.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
    if (needed == 0 && working == 0) return null

    val updatedAt = ordered.maxOf { it.stored.at }
    val primaryHost = ordered.first().host
    val hostLabel = if (ordered.size == 1) names[primaryHost]?.cleanInline() else "${ordered.size} hosts"
    val projects = collectProjects(ordered)
    val workingDetails =
        ordered.flatMap { entry ->
            entry.stored.agents.filter { !it.needsYou }.map { entry.host to it }
        }
    val focus = primaryFocus(ordered, workingDetails, needed)
    val primaryProject = resolvePrimaryProject(focus, workingDetails, projects)
    val subText = formatSubText(primaryProject, hostLabel, ordered.size)

    val url = resolveTapUrl(focus, primaryHost, ordered.size)
    val (actionLabel, actionUrl) = resolveAction(needed, working, focus, primaryHost, url)
    val bodyText =
        if (needed > 0) {
            formatNeededText(needed, working, focus)
        } else {
            formatWorkingText(working, workingDetails.map { it.second }, projects, primaryProject, hostLabel)
        }

    return LiveAgentsState(
        title = formatLiveTitle(needed, working, focus),
        text = bodyText,
        subText = subText,
        shortText = formatShortChip(needed, working),
        url = url,
        actionLabel = actionLabel,
        actionUrl = actionUrl,
        needed = needed,
        working = working,
        done = done,
        updatedAt = updatedAt,
    )
}

internal fun formatShortChip(
    needed: Int,
    working: Int,
): String =
    if (needed > 0) {
        when {
            needed > SHORT_CAP -> "$SHORT_CAP+"
            needed == 1 -> "1 ask"
            needed < DOUBLE_DIGIT -> "$needed asks"
            else -> "$needed ask"
        }
    } else {
        when {
            working > SHORT_CAP -> "$SHORT_CAP+"
            working < DOUBLE_DIGIT -> "$working live"
            else -> "$working run"
        }
    }

private fun primaryFocus(
    ordered: List<HostEntry>,
    workingDetails: List<Pair<String, LiveAgentDetail>>,
    needed: Int,
): FocusTarget? {
    if (needed > 0) {
        ordered.firstNotNullOfOrNull { entry ->
            entry.stored.agents.firstOrNull { it.needsYou }?.let { detail ->
                FocusTarget(
                    host = entry.host,
                    agentId = detail.agentId,
                    callId = detail.callId,
                    name = detail.name,
                    title = detail.title.takeIf { it.isNotBlank() },
                    project = detail.project,
                    askSummary = detail.askSummary,
                )
            }
        }?.let { return it }

        return ordered.firstNotNullOfOrNull { entry ->
            entry.stored.glance.rows.firstOrNull()?.let { row -> row.toFocusTarget(entry.host) }
        }
    }

    val singleWorking = workingDetails.firstOrNull() ?: return null
    val (host, detail) = singleWorking
    return FocusTarget(
        host = host,
        agentId = detail.agentId,
        callId = null,
        name = detail.name,
        title = detail.title.takeIf { it.isNotBlank() },
        project = detail.project,
        askSummary = null,
    )
}

private fun ActivityRow.toFocusTarget(host: String): FocusTarget =
    FocusTarget(
        host = host,
        agentId = agentId,
        callId = null,
        name = name?.cleanInline(),
        title = title.cleanInline(),
        project = null,
        askSummary = null,
    )

private fun resolvePrimaryProject(
    focus: FocusTarget?,
    workingDetails: List<Pair<String, LiveAgentDetail>>,
    projects: List<ActivityProject>,
): String? {
    focus?.project?.let { return it }
    val distinctWorking = workingDetails.mapNotNull { it.second.project }.distinct()
    if (distinctWorking.size == 1) return distinctWorking.first()
    val namedProjects = projects.mapNotNull { it.name.cleanInline() }
    if (namedProjects.size == 1) return namedProjects.first()
    return null
}

private fun formatSubText(
    project: String?,
    hostLabel: String?,
    hostCount: Int,
): String? {
    val cleanProject = project?.cleanInline()
    val cleanHost = hostLabel?.cleanInline()
    return when {
        cleanProject != null && cleanHost != null && !cleanProject.equals(cleanHost, ignoreCase = true) ->
            "$cleanProject · $cleanHost"
        cleanProject != null -> cleanProject
        cleanHost != null -> cleanHost
        hostCount > 1 -> "$hostCount hosts"
        else -> null
    }
}

private fun formatLiveTitle(
    needed: Int,
    working: Int,
    focus: FocusTarget?,
): String {
    val mention = atName(focus?.name)
    if (needed > 0) {
        val askCount = if (needed == 1) "1 ask" else "$needed asks"
        return if (mention != null) "$askCount · $mention" else "$askCount need you"
    }
    if (working == 1) {
        val task = focus?.title?.takeIf { !it.equals(focus.name, ignoreCase = true) }?.ellipsize(MAX_TITLE_TASK)
        return when {
            mention != null && task != null -> "$mention · $task"
            mention != null -> mention
            task != null -> task
            else -> "1 agent working"
        }
    }
    return "$working agents working"
}

private fun formatNeededText(
    needed: Int,
    working: Int,
    focus: FocusTarget?,
): String {
    val summary = (focus?.askSummary ?: focus?.title)?.ellipsize(MAX_BODY_CHARS)
    val extras =
        buildList {
            if (needed > 1) add("+${needed - 1} more")
            if (working > 0) add("$working working")
        }
    return when {
        summary != null && extras.isNotEmpty() -> "$summary · ${extras.joinToString(", ")}"
        summary != null -> summary
        extras.isNotEmpty() -> "Waiting for your reply · ${extras.joinToString(", ")}"
        else -> "Waiting for your reply"
    }
}

private fun formatWorkingText(
    working: Int,
    workingAgents: List<LiveAgentDetail>,
    projects: List<ActivityProject>,
    primaryProject: String?,
    hostLabel: String?,
): String {
    if (working > 1) {
        val mentions = workingAgents.mapNotNull { atName(it.name) }.distinct()
        if (mentions.isNotEmpty()) {
            val shown = mentions.take(MAX_NAMED_AGENTS)
            val remaining = (working - shown.size).coerceAtLeast(0)
            return if (remaining > 0) {
                "${shown.joinToString(", ")} +$remaining more"
            } else {
                "${shown.joinToString(", ")} active"
            }
        }
        val namedProjects = projects.mapNotNull { it.name.cleanInline() }
        if (namedProjects.size > 1) {
            return "Working across ${namedProjects.joinToString(", ")}"
        }
    }
    return when {
        primaryProject != null -> "Working on $primaryProject"
        hostLabel != null -> "Working on $hostLabel"
        working == 1 -> "Agent working"
        else -> "$working agents running"
    }
}

private fun resolveTapUrl(
    focus: FocusTarget?,
    primaryHost: String,
    hostCount: Int,
): String? =
    when {
        focus?.callId != null -> "sikemux://device/${focus.host}/call/${focus.callId}"
        focus?.agentId != null -> "sikemux://device/${focus.host}/chat/${focus.agentId}"
        hostCount == 1 -> "sikemux://device/$primaryHost"
        else -> null
    }

private fun resolveAction(
    needed: Int,
    working: Int,
    focus: FocusTarget?,
    primaryHost: String,
    tapUrl: String?,
): Pair<String, String?> =
    when {
        needed == 1 -> "Review ask" to tapUrl
        needed > 1 -> "Review asks" to "sikemux://device/$primaryHost?tab=calls"
        working == 1 && focus?.agentId != null -> "Open chat" to tapUrl
        else -> "Open" to tapUrl
    }

private fun collectProjects(entries: List<HostEntry>): List<ActivityProject> {
    val totals = linkedMapOf<String, Long>()
    for (entry in entries) {
        for (project in entry.stored.glance.projects) {
            val label = project.name.trim()
            totals[label] = (totals[label] ?: 0L) + project.working
        }
    }
    return totals.entries
        .sortedByDescending { it.value }
        .take(MAX_PROJECTS)
        .map { (name, count) -> ActivityProject(name = name, working = count) }
}

internal fun atName(raw: String?): String? {
    val clean = raw?.cleanInline()?.removePrefix("@")?.trim() ?: return null
    return if (clean.isNotEmpty()) "@$clean" else null
}

internal fun String.cleanInline(): String? = replace(WHITESPACE_RUN, " ").trim().takeIf { it.isNotEmpty() }

private fun String.ellipsize(maxChars: Int): String =
    if (length <= maxChars) this else take(maxChars - 1).trimEnd() + "…"

private val WHITESPACE_RUN = Regex("\\s+")

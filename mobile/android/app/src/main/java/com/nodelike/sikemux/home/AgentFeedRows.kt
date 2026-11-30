package com.nodelike.sikemux.home

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.RecentInfo

internal const val RECENT_INITIAL_LIMIT = 10
internal const val SNOOZED_FOLD_KEY = "snoozed"

@Immutable
data class RecentFeedItem(
    val key: String,
    val host: UnifiedHostEntry,
    val chat: RecentInfo,
    val projectName: String?,
)

@Immutable
internal sealed interface AgentFeedRow {
    val key: String
    val contentType: String

    data class Unpaired(val host: AccountHostInfo) : AgentFeedRow {
        override val key: String = "unpaired:${host.key}"
        override val contentType: String = "unpaired"
    }

    data object AwayBanner : AgentFeedRow {
        override val key: String = "away-note"
        override val contentType: String = "awayNote"
    }

    data class ChiefHeader(
        override val key: String,
        val host: UnifiedHostEntry,
        val project: ProjectInfo,
        val chief: AgentShown?,
        val mixed: Boolean,
        val open: Boolean,
        val foldId: String?,
        val foldCount: Int?,
        val foldOpen: Boolean,
        val teamNeedsYou: Boolean,
        val needsYouMark: Boolean,
    ) : AgentFeedRow {
        override val contentType: String = "chief"
    }

    data class TreeAgent(
        override val key: String,
        val placed: PlacedRow<UnifiedItem>,
        val folds: Boolean,
        val teamHostCore: String?,
        val needsYouMark: Boolean,
    ) : AgentFeedRow {
        override val contentType: String = "tree"
    }

    data class SnoozedHeader(val count: Int, val folded: Boolean) : AgentFeedRow {
        override val key: String = "snoozed-header"
        override val contentType: String = "snoozedHeader"
    }

    data object RecentHeader : AgentFeedRow {
        override val key: String = "recent-header"
        override val contentType: String = "recentHeader"
    }

    data class RecentItem(val item: RecentFeedItem) : AgentFeedRow {
        override val key: String = item.key
        override val contentType: String = "recent"
    }

    data class MoreRecent(val remaining: Int) : AgentFeedRow {
        override val key: String = "more-recent"
        override val contentType: String = "moreRecent"
    }

    data class ResumeNote(val text: String, val failed: Boolean) : AgentFeedRow {
        override val key: String = "resume-note"
        override val contentType: String = "resumeNote"
    }

    data class UncachedHost(val host: UnifiedHostEntry) : AgentFeedRow {
        override val key: String = "uncached:${host.core}"
        override val contentType: String = "uncached"
    }

    data class Empty(val text: String) : AgentFeedRow {
        override val key: String = "empty"
        override val contentType: String = "empty"
    }
}

internal data class FeedBuildInput(
    val teams: List<UnifiedTeam>,
    val snoozed: List<UnifiedItem>,
    val needingAbove: Set<String>,
    val teamFolded: Set<String>,
    val snoozedFolded: Boolean,
    val mixedProjects: Boolean,
    val unpaired: List<AccountHostInfo>,
    val recentItems: List<RecentFeedItem>,
    val showAllRecent: Boolean,
    val resumeNote: Pair<String, Boolean>?,
    val uncachedHosts: List<UnifiedHostEntry>,
    val emptyText: String,
)

internal fun buildFeedRows(input: FeedBuildInput): List<AgentFeedRow> {
    val rows = mutableListOf<AgentFeedRow>()
    input.unpaired.forEach { rows.add(AgentFeedRow.Unpaired(it)) }
    rows.add(AgentFeedRow.AwayBanner)

    val hasTeams = input.teams.any { it.project != null || it.items.isNotEmpty() }
    if (hasTeams) {
        input.teams.forEach { team ->
            appendSingleTeamRows(rows, team, input.teamFolded, input.needingAbove, input.mixedProjects)
        }
    }

    val hasAway = appendSnoozedRows(rows, input.snoozed, input.snoozedFolded)
    appendRecentRows(rows, input.recentItems, input.showAllRecent, input.resumeNote)
    input.uncachedHosts.forEach { rows.add(AgentFeedRow.UncachedHost(it)) }
    val noAgents = !hasTeams && !hasAway
    if (noAgents && input.recentItems.isEmpty() && input.uncachedHosts.isEmpty()) {
        rows.add(AgentFeedRow.Empty(input.emptyText))
    }
    return rows
}

private fun appendSnoozedRows(
    rows: MutableList<AgentFeedRow>,
    snoozed: List<UnifiedItem>,
    snoozedFolded: Boolean,
): Boolean {
    val awayPlaced = layoutTree(snoozed, UnifiedItem::asLeaf, rootDepth = 0, folded = emptySet())
    if (awayPlaced.isEmpty()) return false
    rows.add(AgentFeedRow.SnoozedHeader(count = awayPlaced.size, folded = snoozedFolded))
    if (!snoozedFolded) {
        awayPlaced.forEach { entry ->
            rows.add(
                AgentFeedRow.TreeAgent(
                    key = "s:${entry.item.host.core}:${entry.item.id}",
                    placed = entry,
                    folds = false,
                    teamHostCore = null,
                    needsYouMark = false,
                ),
            )
        }
    }
    return true
}

private fun appendRecentRows(
    rows: MutableList<AgentFeedRow>,
    recentItems: List<RecentFeedItem>,
    showAllRecent: Boolean,
    resumeNote: Pair<String, Boolean>?,
) {
    if (recentItems.isEmpty()) return
    rows.add(AgentFeedRow.RecentHeader)
    val shown = if (showAllRecent) recentItems else recentItems.take(RECENT_INITIAL_LIMIT)
    shown.forEach { rows.add(AgentFeedRow.RecentItem(it)) }
    if (shown.size < recentItems.size) {
        rows.add(AgentFeedRow.MoreRecent(remaining = recentItems.size - shown.size))
    }
    if (resumeNote != null) {
        rows.add(AgentFeedRow.ResumeNote(text = resumeNote.first, failed = resumeNote.second))
    }
}

private fun appendSingleTeamRows(
    rows: MutableList<AgentFeedRow>,
    team: UnifiedTeam,
    teamFolded: Set<String>,
    needingAbove: Set<String>,
    mixedProjects: Boolean,
) {
    val split = if (team.project != null) byStarter(team.items) else StarterSplit(emptyList(), team.items)
    val chiefFoldId = team.project?.let { "chief:${it.id}" }
    val chiefShut = chiefFoldId != null && split.led.isNotEmpty() && chiefFoldId in teamFolded
    val placedLed =
        if (chiefShut) {
            emptyList()
        } else {
            layoutTree(split.led, UnifiedItem::asLeaf, rootDepth = 1, folded = teamFolded)
        }

    val project = team.project
    val host = team.host
    if (project != null && host != null && chiefFoldId != null) {
        val foldedNeedsYou = chiefShut && split.led.any { it.agent?.group == AgentGroup.BLOCKED }
        rows.add(
            AgentFeedRow.ChiefHeader(
                key = "chief:${team.id}",
                host = host,
                project = project,
                chief = team.chief,
                mixed = mixedProjects,
                open = placedLed.isNotEmpty(),
                foldId = if (split.led.isNotEmpty()) chiefFoldId else null,
                foldCount = if (split.led.isNotEmpty()) split.led.size else null,
                foldOpen = !chiefShut,
                teamNeedsYou = foldedNeedsYou,
                needsYouMark = team.chief?.group == AgentGroup.BLOCKED || foldedNeedsYou,
            ),
        )
    }
    appendPlacedTreeRows(rows, placedLed, team.host?.core, teamFolded, needingAbove)
    val placedOwn = layoutTree(split.own, UnifiedItem::asLeaf, rootDepth = 0, folded = teamFolded)
    appendPlacedTreeRows(rows, placedOwn, team.host?.core, teamFolded, needingAbove)
}

private fun appendPlacedTreeRows(
    rows: MutableList<AgentFeedRow>,
    placed: List<PlacedRow<UnifiedItem>>,
    teamHostCore: String?,
    teamFolded: Set<String>,
    needingAbove: Set<String>,
) {
    for (entry in placed) {
        val foldedNeeds = entry.below > 0 && entry.item.id in teamFolded && entry.item.id in needingAbove
        rows.add(
            AgentFeedRow.TreeAgent(
                key = "t:${entry.item.host.core}:${entry.item.id}",
                placed = entry,
                folds = true,
                teamHostCore = teamHostCore,
                needsYouMark = entry.item.agent?.group == AgentGroup.BLOCKED || foldedNeeds,
            ),
        )
    }
}

package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.PauseBackdropEffect
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AgentFeedList(
    treeResult: UnifiedTreeResult,
    hostCount: Int,
    mixedProjects: Boolean,
    unpaired: List<AccountHostInfo>,
    recentItems: List<RecentFeedItem>,
    uncachedHosts: List<UnifiedHostEntry>,
    emptyText: String,
    hub: Hub,
    hostJoins: HostJoins?,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    nowMs: Long,
    refreshing: Boolean,
    onRefresh: () -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenTerminals: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val listState = rememberLazyListState()
    PauseBackdropEffect(active = listState.isScrollInProgress)

    val foldedKeys by foldedStore.folded.collectAsState()
    val teamFolded = remember(foldedKeys) { foldedStore.teamFoldedIds() }
    val snoozedFolded = SNOOZED_FOLD_KEY in foldedKeys

    var showAllRecent by remember { mutableStateOf(false) }
    var resumingKey by remember { mutableStateOf<String?>(null) }
    var resumeNote by remember { mutableStateOf<Pair<String, Boolean>?>(null) }
    var snoozing by remember { mutableStateOf<Pair<String, AgentShown>?>(null) }

    var touching by remember { mutableStateOf(false) }
    var heldOrder by remember { mutableStateOf<List<String>?>(null) }
    val rawIds = remember(treeResult.teams) { treeResult.teams.map { it.id } }
    val stableTeams =
        rememberTouchStabilizedTeams(treeResult.teams, rawIds, touching, heldOrder) { nextHeld, _ ->
            heldOrder = nextHeld
        }
    val rows =
        remember(
            unpaired,
            stableTeams,
            treeResult.snoozed,
            treeResult.needingAbove,
            teamFolded,
            snoozedFolded,
            recentItems,
            showAllRecent,
            resumeNote,
            uncachedHosts,
            mixedProjects,
            emptyText,
        ) {
            buildFeedRows(
                FeedBuildInput(
                    teams = stableTeams,
                    snoozed = treeResult.snoozed,
                    needingAbove = treeResult.needingAbove,
                    teamFolded = teamFolded,
                    snoozedFolded = snoozedFolded,
                    mixedProjects = mixedProjects,
                    unpaired = unpaired,
                    recentItems = recentItems,
                    showAllRecent = showAllRecent,
                    resumeNote = resumeNote,
                    uncachedHosts = uncachedHosts,
                    emptyText = emptyText,
                ),
            )
        }

    val needingRowIndices = remember(rows) { collectNeedingIndices(rows) }
    val offscreen = rememberOffscreenNeedsYou(listState = listState, needingRowIndices = needingRowIndices)

    fun resumeRecent(item: RecentFeedItem) {
        if (resumingKey != null) return
        val errorNote = validateResumeAccess(item, hub)
        if (errorNote != null) {
            haptics.errorReject()
            resumeNote = errorNote
            return
        }
        val conn = hub.live(item.host.core).connection ?: return
        resumeNote = null
        resumingKey = item.key
        scope.launch {
            try {
                onOpenChat(item.host.core, conn.resumeChat(item.chat.id))
            } catch (error: Throwable) {
                haptics.errorReject()
                resumeNote = problemOf(error) to true
            } finally {
                resumingKey = null
            }
        }
    }

    Box(
        modifier =
            modifier
                .fillMaxSize()
                .trackFingerDown(
                    onDownChange = { down ->
                        touching = down
                        if (!down && heldOrder != null) heldOrder = null
                    },
                ),
    ) {
        PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = {
                haptics.pullThreshold()
                onRefresh()
            },
            modifier = Modifier.fillMaxSize(),
        ) {
            LazyColumn(
                state = listState,
                contentPadding =
                    PaddingValues(
                        start = SikemuxSpace.s4,
                        end = SikemuxSpace.s4,
                        top = SikemuxSpace.s1,
                        bottom = SikemuxSpace.s6,
                    ),
                modifier = Modifier.fillMaxSize(),
            ) {
                items(items = rows, key = { it.key }, contentType = { it.contentType }) { row ->
                    RenderFeedRow(
                        row = row,
                        hostCount = hostCount,
                        names = treeResult.names,
                        teamFolded = teamFolded,
                        needingAbove = treeResult.needingAbove,
                        resumingKey = resumingKey,
                        hub = hub,
                        hostJoins = hostJoins,
                        foldedStore = foldedStore,
                        toast = toast,
                        nowMs = nowMs,
                        onOpenChat = onOpenChat,
                        onOpenTerminals = onOpenTerminals,
                        onHoldAgent = { core, agent -> snoozing = core to agent },
                        onResumeRecent = ::resumeRecent,
                        onShowMoreRecent = { showAllRecent = true },
                    )
                }
            }
        }

        NeedsYouChip(
            count = offscreen.aboveCount,
            up = true,
            onClick = { offscreen.nearestAbove?.let { scope.launch { listState.animateScrollToItem(it) } } },
            modifier = Modifier.align(Alignment.TopCenter).padding(top = SikemuxSpace.s2),
        )
        NeedsYouChip(
            count = offscreen.belowCount,
            up = false,
            onClick = { offscreen.nearestBelow?.let { scope.launch { listState.animateScrollToItem(it) } } },
            modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = SikemuxSpace.s3),
        )
    }

    val snoozingPair = snoozing
    if (snoozingPair != null) {
        AwaySheet(
            core = snoozingPair.first,
            shown = snoozingPair.second,
            hub = hub,
            toast = toast,
            onDismiss = { snoozing = null },
        )
    }
}

private fun collectNeedingIndices(rows: List<AgentFeedRow>): List<Int> =
    rows.mapIndexedNotNull { index, row ->
        val flagged =
            when (row) {
                is AgentFeedRow.ChiefHeader -> row.needsYouMark
                is AgentFeedRow.TreeAgent -> row.needsYouMark
                else -> false
            }
        if (flagged) index else null
    }

private fun validateResumeAccess(
    item: RecentFeedItem,
    hub: Hub,
): Pair<String, Boolean>? =
    when {
        !item.host.full -> "This phone can only watch ${item.host.name}." to false
        hub.live(item.host.core).connection == null -> "Not connected to ${item.host.name}." to true
        else -> null
    }

@Composable
private fun rememberTouchStabilizedTeams(
    teams: List<UnifiedTeam>,
    rawIds: List<String>,
    touching: Boolean,
    heldOrder: List<String>?,
    onStateUpdate: (List<String>?, List<String>) -> Unit,
): List<UnifiedTeam> {
    var lastIds by remember { mutableStateOf<List<String>>(emptyList()) }
    LaunchedEffect(rawIds, touching) {
        if (touching && lastIds.isNotEmpty() && lastIds != rawIds) {
            if (heldOrder == null) onStateUpdate(lastIds, lastIds)
        } else if (!touching) {
            lastIds = rawIds
            onStateUpdate(heldOrder, rawIds)
        }
    }
    return remember(teams, heldOrder) { keptStillTeams(teams, heldOrder) }
}

private fun Modifier.trackFingerDown(onDownChange: (Boolean) -> Unit): Modifier =
    pointerInput(Unit) {
        awaitPointerEventScope {
            var previous = false
            while (true) {
                val down = awaitPointerEvent(PointerEventPass.Initial).changes.any { it.pressed }
                if (down != previous) {
                    previous = down
                    onDownChange(down)
                }
            }
        }
    }

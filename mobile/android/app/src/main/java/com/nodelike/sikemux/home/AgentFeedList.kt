package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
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
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.PauseBackdropEffect
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AgentFeedList(
    treeResult: UnifiedTreeResult,
    mixedProjects: Boolean,
    recentItems: List<RecentFeedItem>,
    emptyText: String,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    nowMs: Long,
    refreshing: Boolean,
    onRefresh: () -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenTerminal: (core: String, session: Long, title: String) -> Unit = { _, _, _ -> },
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
    var swipeClose by remember { mutableStateOf(SwipeCloseCoordinatorState()) }

    LaunchedEffect(listState.isScrollInProgress) {
        if (listState.isScrollInProgress && swipeClose.revealedKey != null && swipeClose.confirming == null) {
            swipeClose = swipeClose.copy(revealedKey = null)
        }
    }

    var touching by remember { mutableStateOf(false) }
    var heldOrder by remember { mutableStateOf<List<String>?>(null) }
    val rawIds = remember(treeResult.teams) { treeResult.teams.map { it.id } }
    val stableTeams =
        rememberTouchStabilizedTeams(treeResult.teams, rawIds, touching, heldOrder) { nextHeld, _ ->
            heldOrder = nextHeld
        }
    val showProjectLabels = mixedProjects && treeResult.multiProject
    val rows =
        remember(
            stableTeams,
            treeResult.snoozed,
            teamFolded,
            snoozedFolded,
            recentItems,
            showAllRecent,
            resumeNote,
            showProjectLabels,
            emptyText,
        ) {
            buildFeedRows(
                FeedBuildInput(
                    teams = stableTeams,
                    snoozed = treeResult.snoozed,
                    teamFolded = teamFolded,
                    snoozedFolded = snoozedFolded,
                    mixedProjects = showProjectLabels,
                    recentItems = recentItems,
                    showAllRecent = showAllRecent,
                    resumeNote = resumeNote,
                    emptyText = emptyText,
                ),
            )
        }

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
            val bottomClearance = LocalBottomBarClearance.current
            LazyColumn(
                state = listState,
                contentPadding =
                    PaddingValues(
                        start = SikemuxSpace.s4,
                        end = SikemuxSpace.s4,
                        top = SikemuxSpace.s1,
                        bottom = SikemuxSpace.s6 + bottomClearance,
                    ),
                modifier = Modifier.fillMaxSize(),
            ) {
                items(items = rows, key = { it.key }, contentType = { it.contentType }) { row ->
                    RenderFeedRow(
                        row = row,
                        names = treeResult.names,
                        teamFolded = teamFolded,
                        needingAbove = treeResult.needingAbove,
                        resumingKey = resumingKey,
                        hub = hub,
                        foldedStore = foldedStore,
                        toast = toast,
                        nowMs = nowMs,
                        onOpenChat = onOpenChat,
                        onOpenTerminal = onOpenTerminal,
                        onHoldAgent = { core, agent -> snoozing = core to agent },
                        revealedCloseKey = swipeClose.revealedKey,
                        onRevealCloseChange = { key, revealed ->
                            swipeClose = swipeClose.onRevealChange(key, revealed)
                        },
                        onRequestCloseAgent = { target ->
                            swipeClose = swipeClose.onRequestConfirm(target)
                        },
                        onResumeRecent = ::resumeRecent,
                        onShowMoreRecent = { showAllRecent = true },
                    )
                }
            }
        }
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

    val closingTarget = swipeClose.confirming
    if (closingTarget != null) {
        CloseAgentConfirmSheet(
            target = closingTarget,
            onDismiss = { swipeClose = swipeClose.onCancelConfirm() },
            onConfirm = {
                haptics.askDeny()
                swipeClose = swipeClose.onCommitClose()
                performCloseAgent(
                    scope = scope,
                    hub = hub,
                    toast = toast,
                    target = closingTarget,
                    onErrorHaptic = haptics::errorReject,
                )
            },
        )
    }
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

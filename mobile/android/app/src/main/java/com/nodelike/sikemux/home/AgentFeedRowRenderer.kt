package com.nodelike.sikemux.home

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
internal fun RenderFeedRow(
    row: AgentFeedRow,
    names: Map<String, String>,
    teamOpen: Set<String>,
    needingAbove: Set<String>,
    resumingKey: String?,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    nowMs: Long,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenTerminal: (core: String, session: Long, title: String) -> Unit,
    onHoldAgent: (core: String, shown: AgentShown) -> Unit,
    revealedCloseKey: String?,
    onRevealCloseChange: (rowKey: String, revealed: Boolean) -> Unit,
    onRequestCloseAgent: (CloseAgentTarget) -> Unit,
    onResumeRecent: (RecentFeedItem) -> Unit,
    onShowMoreRecent: () -> Unit,
) {
    when (row) {
        AgentFeedRow.AwayBanner -> AwayNoteBanner(controller = toast)
        is AgentFeedRow.ChiefHeader ->
            ChiefFeedRow(row, hub, foldedStore, nowMs, onOpenChat)
        is AgentFeedRow.TreeAgent ->
            TreeAgentFeedRow(
                row,
                names,
                teamOpen,
                needingAbove,
                hub,
                foldedStore,
                nowMs,
                onOpenChat,
                onOpenTerminal,
                onHoldAgent,
                revealedCloseKey,
                onRevealCloseChange,
                onRequestCloseAgent,
            )
        is AgentFeedRow.SnoozedHeader -> SnoozedHeaderRow(row, foldedStore)
        AgentFeedRow.RecentHeader -> SectionLabel(text = "Recent")
        is AgentFeedRow.RecentItem -> {
            Box(modifier = if (row.item.host.stale) Modifier.alpha(0.6f) else Modifier) {
                RecentChatRow(
                    chat = row.item.chat,
                    nowMs = nowMs,
                    resuming = resumingKey == row.item.key,
                    projectName = row.item.projectName,
                    onResume = { onResumeRecent(row.item) },
                )
            }
        }
        is AgentFeedRow.MoreRecent -> MoreRecentRow(row.remaining, onShowMoreRecent)
        is AgentFeedRow.ResumeNote -> {
            Text(
                text = row.text,
                style = SikemuxTheme.typography.ui(12.5f),
                color = if (row.failed) SikemuxTheme.palette.danger else SikemuxTheme.palette.tertiary,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s2),
            )
        }
        is AgentFeedRow.Empty -> HomeEmptyState(icon = PhoneIcons.Agent, text = row.text)
    }
}

@Composable
private fun ChiefFeedRow(
    row: AgentFeedRow.ChiefHeader,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    nowMs: Long,
    onOpenChat: (core: String, agentId: String) -> Unit,
) {
    Box(modifier = if (row.host.stale) Modifier.alpha(0.6f) else Modifier) {
        TreeLines(open = row.open) {
            ChiefRow(
                core = row.host.core,
                project = row.project,
                shown = row.chief,
                mixed = row.mixed,
                nowMs = nowMs,
                hub = hub,
                onOpenChat = onOpenChat,
                foldCount = row.foldCount,
                foldOpen = row.foldOpen,
                onToggleFold = row.foldId?.let { id -> { foldedStore.toggleTeam(id) } },
                teamNeedsYou = row.teamNeedsYou,
            )
        }
    }
}

@Composable
private fun TreeAgentFeedRow(
    row: AgentFeedRow.TreeAgent,
    names: Map<String, String>,
    teamOpen: Set<String>,
    needingAbove: Set<String>,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    nowMs: Long,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenTerminal: (core: String, session: Long, title: String) -> Unit,
    onHoldAgent: (core: String, shown: AgentShown) -> Unit,
    revealedCloseKey: String?,
    onRevealCloseChange: (rowKey: String, revealed: Boolean) -> Unit,
    onRequestCloseAgent: (CloseAgentTarget) -> Unit,
) {
    val placed = row.placed
    val entry = placed.item
    val hasFold = row.folds && placed.below > 0
    val foldOpen = entry.id in teamOpen
    val teamNeedsYou = hasFold && !foldOpen && entry.id in needingAbove
    val leadName = placed.leadApart?.let(names::get)
    val toggleFold: (() -> Unit)? = if (hasFold) ({ foldedStore.toggleTeam(entry.id) }) else null
    val closeTarget = resolveCloseAgentTarget(rowKey = row.key, entry = entry, hub = hub)

    val faceMotion = entry.host.view?.faceStyle?.motion ?: true
    SwipeToCloseAgentRow(
        rowKey = row.key,
        enabled = closeTarget != null,
        revealed = revealedCloseKey == row.key,
        onRevealChange = { revealed -> onRevealCloseChange(row.key, revealed) },
        onRequestClose = { closeTarget?.let(onRequestCloseAgent) },
    ) {
        Box(modifier = if (entry.host.stale) Modifier.alpha(0.6f) else Modifier) {
            TreeLines(depth = placed.depth, lines = placed.lines, open = placed.open) {
                when {
                    entry.worker != null -> {
                        WorkerAgentRow(
                            worker = entry.worker,
                            nowMs = nowMs,
                            paired = hub.device(entry.worker.hostId) != null,
                            onOpenChat = onOpenChat,
                            leadName = leadName,
                            projectTag = row.projectTag,
                            foldCount = if (hasFold) placed.below else null,
                            foldOpen = foldOpen,
                            onToggleFold = toggleFold,
                            teamNeedsYou = teamNeedsYou,
                            faceMotion = faceMotion,
                        )
                    }
                    entry.agent != null && entry.agent.session == null -> {
                        ChatAgentRow(
                            shown = entry.agent,
                            nowMs = nowMs,
                            onOpen = { onOpenChat(entry.host.core, entry.agent.agentId) },
                            onHold = if (entry.host.full) ({ onHoldAgent(entry.host.core, entry.agent) }) else null,
                            leadName = leadName,
                            projectTag = row.projectTag,
                            foldCount = if (hasFold) placed.below else null,
                            foldOpen = foldOpen,
                            onToggleFold = toggleFold,
                            teamNeedsYou = teamNeedsYou,
                            faceMotion = faceMotion,
                        )
                    }
                    entry.agent != null -> {
                        val session = entry.agent.session
                        TerminalAgentRow(
                            shown = entry.agent,
                            nowMs = nowMs,
                            onOpen =
                                session?.let { id ->
                                    { onOpenTerminal(entry.host.core, id, entry.agent.title) }
                                },
                            onHold = if (entry.host.full) ({ onHoldAgent(entry.host.core, entry.agent) }) else null,
                            leadName = leadName,
                            projectTag = row.projectTag,
                            foldCount = if (hasFold) placed.below else null,
                            foldOpen = foldOpen,
                            onToggleFold = toggleFold,
                            teamNeedsYou = teamNeedsYou,
                            faceMotion = faceMotion,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun SnoozedHeaderRow(
    row: AgentFeedRow.SnoozedHeader,
    foldedStore: FoldedGroupsStore,
) {
    val haptics = LocalHaptics.current
    SnoozedFoldHeader(
        count = row.count,
        folded = row.folded,
        onToggle = { haptics.treeFold(foldedStore.toggle(SNOOZED_FOLD_KEY)) },
    )
}

@Composable
fun SnoozedFoldHeader(
    count: Int,
    folded: Boolean,
    onToggle: () -> Unit,
) {
    val rotation by animateFloatAsState(
        targetValue = if (folded) 0f else 90f,
        animationSpec = SikemuxMotion.snappy(SikemuxTheme.reducedMotion),
        label = "snoozedChevron",
    )
    Box(modifier = Modifier.clickable(role = Role.Button, onClick = onToggle)) {
        SectionLabel(
            text = "Snoozed",
            count = count,
            action = {
                BrandMark(
                    vector = PhoneIcons.Chevron,
                    size = 12.dp,
                    tint = SikemuxTheme.palette.tertiary,
                    modifier = Modifier.rotate(rotation),
                )
            },
        )
    }
}

@Composable
private fun MoreRecentRow(
    remaining: Int,
    onShowMore: () -> Unit,
) {
    val haptics = LocalHaptics.current
    Box(
        contentAlignment = Alignment.CenterStart,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 40.dp)
                .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                .clickable(
                    role = Role.Button,
                    onClick = {
                        haptics.tabSwitch()
                        onShowMore()
                    },
                )
                .padding(start = 38.dp, end = SikemuxSpace.s2),
    ) {
        Text(text = "Show $remaining more", style = SikemuxTheme.typography.meta, color = SikemuxTheme.palette.tertiary)
    }
}

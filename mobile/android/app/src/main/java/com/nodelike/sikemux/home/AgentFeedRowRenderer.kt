package com.nodelike.sikemux.home

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
internal fun RenderFeedRow(
    row: AgentFeedRow,
    hostCount: Int,
    names: Map<String, String>,
    teamFolded: Set<String>,
    needingAbove: Set<String>,
    resumingKey: String?,
    hub: Hub,
    hostJoins: HostJoins?,
    foldedStore: FoldedGroupsStore,
    toast: AwayToastController,
    nowMs: Long,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenTerminals: () -> Unit,
    onHoldAgent: (core: String, shown: AgentShown) -> Unit,
    onResumeRecent: (RecentFeedItem) -> Unit,
    onShowMoreRecent: () -> Unit,
) {
    when (row) {
        is AgentFeedRow.Unpaired -> {
            Box(modifier = Modifier.padding(bottom = SikemuxSpace.s2)) {
                AccountHostCard(host = row.host, hostJoins = hostJoins)
            }
        }
        AgentFeedRow.AwayBanner -> AwayNoteBanner(controller = toast)
        is AgentFeedRow.ChiefHeader ->
            ChiefFeedRow(row, hostCount, hub, foldedStore, nowMs, onOpenChat)
        is AgentFeedRow.TreeAgent ->
            TreeAgentFeedRow(
                row,
                hostCount,
                names,
                teamFolded,
                needingAbove,
                hub,
                foldedStore,
                nowMs,
                onOpenChat,
                onOpenTerminals,
                onHoldAgent,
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
                    hostTag = if (hostCount > 1) row.item.host.name else null,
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
        is AgentFeedRow.UncachedHost -> UncachedHostRow(row.host, hub)
        is AgentFeedRow.Empty -> HomeEmptyState(icon = PhoneIcons.Agent, text = row.text)
    }
}

@Composable
private fun ChiefFeedRow(
    row: AgentFeedRow.ChiefHeader,
    hostCount: Int,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    nowMs: Long,
    onOpenChat: (core: String, agentId: String) -> Unit,
) {
    val hostTag = if (hostCount > 1) row.host.name else null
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
                onToggleFold = row.foldId?.let { id -> { foldedStore.toggle(teamFoldKey(id)) } },
                teamNeedsYou = row.teamNeedsYou,
                hostTag = hostTag,
            )
        }
    }
}

@Composable
private fun TreeAgentFeedRow(
    row: AgentFeedRow.TreeAgent,
    hostCount: Int,
    names: Map<String, String>,
    teamFolded: Set<String>,
    needingAbove: Set<String>,
    hub: Hub,
    foldedStore: FoldedGroupsStore,
    nowMs: Long,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenTerminals: () -> Unit,
    onHoldAgent: (core: String, shown: AgentShown) -> Unit,
) {
    val placed = row.placed
    val entry = placed.item
    val hasFold = row.folds && placed.below > 0
    val foldOpen = entry.id !in teamFolded
    val teamNeedsYou = hasFold && !foldOpen && entry.id in needingAbove
    val leadName = placed.leadApart?.let(names::get)
    val rowHostTag =
        if (shouldShowHostTag(hostCount, entry.host.core, row.teamHostCore)) entry.host.name else null
    val toggleFold: (() -> Unit)? = if (hasFold) ({ foldedStore.toggle(teamFoldKey(entry.id)) }) else null

    val faceMotion = entry.host.view?.faceStyle?.motion ?: true
    Box(modifier = if (entry.host.stale) Modifier.alpha(0.6f) else Modifier) {
        TreeLines(depth = placed.depth, lines = placed.lines, open = placed.open) {
            when {
                entry.worker != null -> {
                    WorkerAgentRow(
                        worker = entry.worker,
                        nowMs = nowMs,
                        paired = hub.device(entry.worker.hostId) != null,
                        showHostTag = hostCount > 1,
                        onOpenChat = onOpenChat,
                        leadName = leadName,
                        foldCount = if (hasFold) placed.below else null,
                        foldOpen = foldOpen,
                        onToggleFold = toggleFold,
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
                        hostTag = rowHostTag,
                        foldCount = if (hasFold) placed.below else null,
                        foldOpen = foldOpen,
                        onToggleFold = toggleFold,
                        teamNeedsYou = teamNeedsYou,
                        faceMotion = faceMotion,
                    )
                }
                entry.agent != null -> {
                    TerminalAgentRow(
                        shown = entry.agent,
                        nowMs = nowMs,
                        onOpenTerminals = onOpenTerminals,
                        onHold = if (entry.host.full) ({ onHoldAgent(entry.host.core, entry.agent) }) else null,
                        leadName = leadName,
                        hostTag = rowHostTag,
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

@Composable
private fun SnoozedHeaderRow(
    row: AgentFeedRow.SnoozedHeader,
    foldedStore: FoldedGroupsStore,
) {
    val haptics = LocalHaptics.current
    val rotation by animateFloatAsState(
        targetValue = if (row.folded) 0f else 90f,
        animationSpec = SikemuxMotion.snappy(SikemuxTheme.reducedMotion),
        label = "snoozedChevron",
    )
    Box(
        modifier =
            Modifier.clickable(
                role = Role.Button,
                onClick = { haptics.treeFold(foldedStore.toggle(SNOOZED_FOLD_KEY)) },
            ),
    ) {
        SectionLabel(
            text = "Snoozed",
            count = row.count,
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

@Composable
private fun UncachedHostRow(
    host: UnifiedHostEntry,
    hub: Hub,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 42.dp)
                .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                .clickable(
                    role = Role.Button,
                    onClick = {
                        haptics.tabSwitch()
                        if (!host.connecting) hub.retry(host.core)
                    },
                )
                .padding(horizontal = SikemuxSpace.s2),
    ) {
        if (host.connecting) WorkingSquares() else StatusDot(color = palette.rest, size = 7.dp, hollow = true)
        Text(
            text = if (host.connecting) "Reaching ${host.name}…" else "${host.name} · ${host.status.line}",
            style = SikemuxTheme.typography.meta,
            color = palette.tertiary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

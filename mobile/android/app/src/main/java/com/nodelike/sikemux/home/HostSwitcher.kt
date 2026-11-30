package com.nodelike.sikemux.home

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun HostSwitcher(
    hosts: List<UnifiedHostEntry>,
    selectedCore: String?,
    onSelect: (core: String?) -> Unit,
    onOpenHosts: () -> Unit,
    onManageHost: (PairedDevice) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (hosts.size < 2) return
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current

    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
    ) {
        LazyRow(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            contentPadding = PaddingValues(start = SikemuxSpace.s4, end = SikemuxSpace.s2),
            modifier = Modifier.weight(1f),
        ) {
            item(key = "all") {
                HostSwitcherPill(
                    label = "All",
                    selected = selectedCore == null,
                    statusDot = null,
                    counts = null,
                    onClick = {
                        if (selectedCore != null) haptics.hostPill()
                        onSelect(null)
                    },
                    onLongClick = null,
                )
            }
            items(items = hosts, key = { it.core }) { entry ->
                val counts = remember(entry.view) { hostActivityCounts(entry.view) }
                val dotState =
                    when {
                        entry.showOnline -> HostDotState.Online
                        entry.connecting -> HostDotState.Connecting
                        else -> HostDotState.Offline
                    }
                HostSwitcherPill(
                    label = entry.name,
                    selected = selectedCore == entry.core,
                    statusDot = dotState,
                    counts = counts,
                    onClick = {
                        if (selectedCore != entry.core) haptics.hostPill()
                        onSelect(entry.core)
                    },
                    onLongClick = {
                        haptics.longPressMenu()
                        onManageHost(entry.device)
                    },
                )
            }
        }

        val manageShape = RoundedCornerShape(SikemuxRadius.rowPress)
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .padding(start = SikemuxSpace.s1, end = SikemuxSpace.s4)
                    .size(32.dp)
                    .clip(manageShape)
                    .background(palette.raised.copy(alpha = 0.72f))
                    .border(1.dp, palette.border, manageShape)
                    .clickable(
                        role = Role.Button,
                        onClick = {
                            haptics.tabSwitch()
                            onOpenHosts()
                        },
                    )
                    .semantics { contentDescription = "Manage hosts" },
        ) {
            BrandMark(vector = PhoneIcons.More, size = 16.dp, tint = palette.tertiary)
        }
    }
}

private enum class HostDotState {
    Online,
    Connecting,
    Offline,
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun HostSwitcherPill(
    label: String,
    selected: Boolean,
    statusDot: HostDotState?,
    counts: HostActivityCounts?,
    onClick: () -> Unit,
    onLongClick: (() -> Unit)?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = if (pressed && !reduced) 0.96f else 1f,
        animationSpec = SikemuxMotion.tactile(reduced),
        label = "hostPillScale",
    )
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .defaultMinSize(minHeight = 32.dp)
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .clip(shape)
                .background(if (selected) palette.active else palette.raised.copy(alpha = 0.72f))
                .border(1.dp, if (selected) palette.borderStrong else palette.border, shape)
                .combinedClickable(
                    role = Role.Tab,
                    interactionSource = interaction,
                    indication = null,
                    onClick = onClick,
                    onLongClick = onLongClick,
                )
                .padding(horizontal = 11.dp)
                .semantics { this.selected = selected },
    ) {
        if (statusDot != null) {
            when (statusDot) {
                HostDotState.Online -> StatusDot(color = palette.live, size = 7.dp)
                HostDotState.Connecting -> StatusDot(color = palette.warn, size = 7.dp)
                HostDotState.Offline -> StatusDot(color = palette.rest, size = 7.dp, hollow = true)
            }
        }
        Text(
            text = label,
            style = typography.ui(13f, FontWeight.Medium),
            color = if (selected) palette.ink else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.widthIn(max = 140.dp),
        )
        if (counts != null) {
            when {
                counts.asks > 0 ->
                    Text(
                        text = counts.asks.toString(),
                        style = typography.ui(11f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
                        color = palette.warn,
                        maxLines = 1,
                    )
                counts.working > 0 ->
                    Text(
                        text = counts.working.toString(),
                        style = typography.ui(11f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
                        color = palette.live,
                        maxLines = 1,
                    )
            }
        }
    }
}

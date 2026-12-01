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
import androidx.compose.runtime.Immutable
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
import com.nodelike.sikemux.core.HostJoinState
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private val HOST_PILL_SHAPE = RoundedCornerShape(SikemuxRadius.rowPress)

@Immutable
private data class HostSwitcherItem(
    val core: String,
    val label: String,
    val dotState: HostDotState,
    val workingCount: Int,
    val device: PairedDevice?,
)

@Composable
fun HostSwitcher(
    hosts: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
    selectedCore: String?,
    onSelect: (core: String?) -> Unit,
    onOpenHosts: () -> Unit,
    onManageHost: (PairedDevice) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (hosts.size + unpaired.size < 2) return
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val pillItems =
        remember(hosts, unpaired, joinStates) {
            buildHostSwitcherItems(hosts, unpaired, joinStates)
        }

    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
    ) {
        LazyRow(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            contentPadding = PaddingValues(start = SikemuxSpace.s4, end = SikemuxSpace.s2),
            modifier = Modifier.weight(1f),
        ) {
            item(key = "all", contentType = "all") {
                HostSwitcherPill(
                    label = "All",
                    selected = selectedCore == null,
                    statusDot = null,
                    workingCount = 0,
                    onClick = {
                        if (selectedCore != null) haptics.hostPill()
                        onSelect(null)
                    },
                    onLongClick = null,
                )
            }
            items(items = pillItems, key = { it.core }, contentType = { "host" }) { item ->
                HostSwitcherPill(
                    label = item.label,
                    selected = selectedCore == item.core,
                    statusDot = item.dotState,
                    workingCount = item.workingCount,
                    onClick = {
                        if (selectedCore != item.core) haptics.hostPill()
                        onSelect(item.core)
                    },
                    onLongClick = {
                        haptics.longPressMenu()
                        if (item.device != null) {
                            onManageHost(item.device)
                        } else {
                            onOpenHosts()
                        }
                    },
                )
            }
        }

        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .padding(start = SikemuxSpace.s1, end = SikemuxSpace.s4)
                    .size(32.dp)
                    .clip(HOST_PILL_SHAPE)
                    .background(palette.raised.copy(alpha = 0.72f))
                    .border(1.dp, palette.border, HOST_PILL_SHAPE)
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

private enum class HostDotState(val rank: Int) {
    Online(0),
    Connecting(1),
    Offline(2),
}

private fun buildHostSwitcherItems(
    hosts: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    joinStates: Map<String, HostJoinState>,
): List<HostSwitcherItem> {
    val items = ArrayList<HostSwitcherItem>(hosts.size + unpaired.size)
    hosts.forEach { entry ->
        val dotState =
            when {
                entry.showOnline -> HostDotState.Online
                entry.connecting -> HostDotState.Connecting
                else -> HostDotState.Offline
            }
        val working = if (entry.showOnline) hostActivityCounts(entry.view).working else 0
        items.add(
            HostSwitcherItem(
                core = entry.core,
                label = entry.name,
                dotState = dotState,
                workingCount = working,
                device = entry.device,
            ),
        )
    }
    unpaired.forEach { host ->
        val dotState =
            if (joinStates[host.key] is HostJoinState.Joining) {
                HostDotState.Connecting
            } else {
                HostDotState.Offline
            }
        items.add(
            HostSwitcherItem(
                core = host.key,
                label = host.name,
                dotState = dotState,
                workingCount = 0,
                device = null,
            ),
        )
    }
    return items.sortedBy { it.dotState.rank }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun HostSwitcherPill(
    label: String,
    selected: Boolean,
    statusDot: HostDotState?,
    workingCount: Int,
    onClick: () -> Unit,
    onLongClick: (() -> Unit)?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scaleState =
        animateFloatAsState(
            targetValue = if (pressed && !reduced) 0.96f else 1f,
            animationSpec = SikemuxMotion.tactile(reduced),
            label = "hostPillScale",
        )

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .defaultMinSize(minHeight = 32.dp)
                .graphicsLayer {
                    val s = scaleState.value
                    scaleX = s
                    scaleY = s
                }
                .clip(HOST_PILL_SHAPE)
                .background(if (selected) palette.active else palette.raised.copy(alpha = 0.72f))
                .border(1.dp, if (selected) palette.borderStrong else palette.border, HOST_PILL_SHAPE)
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
            val dotColor =
                when (statusDot) {
                    HostDotState.Online -> palette.live
                    HostDotState.Connecting -> palette.warn
                    HostDotState.Offline -> palette.danger
                }
            StatusDot(color = dotColor, size = 7.dp)
        }
        Text(
            text = label,
            style = typography.ui(13f, FontWeight.Medium),
            color = if (selected) palette.ink else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.widthIn(max = 140.dp),
        )
        if (workingCount > 0) {
            Text(
                text = workingCount.toString(),
                style = typography.ui(11f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
                color = palette.live,
                maxLines = 1,
            )
        }
    }
}

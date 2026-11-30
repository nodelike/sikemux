package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.pager.PagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop

@Composable
fun rememberMinuteClockMs(): Long {
    val active = LocalAnimationsActive.current
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(active) {
        if (!active) return@LaunchedEffect
        nowMs = System.currentTimeMillis()
        while (true) {
            val current = System.currentTimeMillis()
            val remainder = 60_000L - (current % 60_000L)
            delay(remainder.coerceAtLeast(1_000L))
            nowMs = System.currentTimeMillis()
        }
    }
    return nowMs
}

private val TABS_OUTER_SHAPE = RoundedCornerShape(SikemuxRadius.control)
private val TABS_ITEM_SHAPE = RoundedCornerShape(SikemuxRadius.trackItem)

@Composable
internal fun PagerTabSwipeHaptics(
    pagerState: PagerState,
    consumeProgrammatic: (Int) -> Boolean,
) {
    val haptics = LocalHaptics.current
    LaunchedEffect(pagerState) {
        snapshotFlow { pagerState.settledPage }
            .distinctUntilChanged()
            .drop(1)
            .collect { settled ->
                if (!consumeProgrammatic(settled)) {
                    haptics.tabSwitch()
                }
            }
    }
}

@Composable
fun HostTabs(
    selectedTab: HomeTab,
    openAsksCount: Int,
    onSelect: (HomeTab) -> Unit,
    modifier: Modifier = Modifier,
    indicatorPosition: Float = selectedTab.ordinal.toFloat(),
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val tabCount = HomeTab.entries.size

    BoxWithConstraints(
        modifier =
            modifier
                .fillMaxWidth()
                .height(38.dp)
                .clip(TABS_OUTER_SHAPE)
                .background(palette.raised.copy(alpha = 0.82f))
                .border(1.dp, palette.border, TABS_OUTER_SHAPE)
                .padding(3.dp),
    ) {
        val segmentWidth = maxWidth / tabCount
        val clamped = indicatorPosition.coerceIn(0f, (tabCount - 1).toFloat())
        Box(
            modifier =
                Modifier
                    .graphicsLayer { translationX = clamped * segmentWidth.toPx() }
                    .width(segmentWidth)
                    .fillMaxHeight()
                    .clip(TABS_ITEM_SHAPE)
                    .background(palette.active),
        )
        Row(modifier = Modifier.fillMaxSize()) {
            HomeTab.entries.forEach { tab ->
                val isSelected = tab == selectedTab
                val icon =
                    when (tab) {
                        HomeTab.Agents -> PhoneIcons.Agent
                        HomeTab.Terminals -> PhoneIcons.Terminal
                        HomeTab.Asks -> PhoneIcons.Message
                        HomeTab.Artifacts -> PhoneIcons.Presentation
                    }
                val tint =
                    when (tab) {
                        HomeTab.Agents -> palette.accent
                        HomeTab.Terminals -> palette.warn
                        HomeTab.Asks -> palette.warn
                        HomeTab.Artifacts -> palette.live
                    }

                Row(
                    horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterHorizontally),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier =
                        Modifier
                            .weight(1f)
                            .fillMaxHeight()
                            .clip(TABS_ITEM_SHAPE)
                            .clickable(
                                role = Role.Tab,
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                                onClick = {
                                    if (!isSelected) haptics.tabSwitch()
                                    onSelect(tab)
                                },
                            )
                            .padding(horizontal = 4.dp)
                            .semantics { selected = isSelected },
                ) {
                    BrandMark(vector = icon, size = 14.dp, tint = tint)
                    Text(
                        text = tab.label,
                        style = typography.ui(12.5f, if (isSelected) FontWeight.SemiBold else FontWeight.Medium),
                        color = if (isSelected) palette.ink else palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (tab == HomeTab.Asks && openAsksCount > 0) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier =
                                Modifier
                                    .clip(CircleShape)
                                    .background(palette.warn.copy(alpha = 0.22f))
                                    .padding(horizontal = 5.dp, vertical = 1.dp),
                        ) {
                            Text(
                                text = openAsksCount.toString(),
                                style = typography.ui(10.5f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
                                color = palette.warn,
                                maxLines = 1,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
fun HomeEmptyState(
    icon: ImageVector,
    text: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier = modifier.fillMaxWidth().padding(vertical = 48.dp, horizontal = SikemuxSpace.s6),
    ) {
        BrandMark(vector = icon, size = 24.dp, tint = palette.tertiary)
        Text(
            text = text,
            style = typography.meta,
            color = palette.tertiary,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
fun HomePromptState(
    icon: ImageVector,
    title: String,
    modifier: Modifier = Modifier,
    body: String? = null,
    content: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier = modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s6, vertical = 48.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(52.dp)
                    .clip(RoundedCornerShape(SikemuxRadius.card))
                    .background(palette.raised)
                    .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.card)),
        ) {
            BrandMark(vector = icon, size = 24.dp, tint = palette.secondary)
        }
        Text(
            text = title,
            style = typography.heading,
            color = palette.ink,
            textAlign = TextAlign.Center,
        )
        if (body != null) {
            Text(
                text = body,
                style = typography.meta,
                color = palette.tertiary,
                textAlign = TextAlign.Center,
            )
        }
        content?.invoke()
    }
}

@Composable
fun DefaultAvatarButton(
    label: String?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val initial =
        label
            ?.trim()
            ?.firstOrNull { it.isLetterOrDigit() }
            ?.uppercaseChar()
            ?.toString()
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(44.dp)
                .clip(CircleShape)
                .clickable(
                    role = Role.Button,
                    onClick = {
                        haptics.tabSwitch()
                        onClick()
                    },
                ),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(28.dp)
                    .clip(CircleShape)
                    .background(palette.active)
                    .border(1.dp, palette.borderStrong, CircleShape),
        ) {
            if (initial != null) {
                Text(
                    text = initial,
                    style = typography.ui(12f, FontWeight.SemiBold),
                    color = palette.ink,
                )
            } else {
                BrandMark(vector = PhoneIcons.User, size = 15.dp, tint = palette.ink)
            }
        }
    }
}

package com.nodelike.sikemux.home

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.PagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.LocalHaptics

private val DOCK_HEIGHT = 60.dp
private val DOCK_ORB_GAP = 10.dp
private val DOCK_MAX_WIDTH = 360.dp
private val DOCK_HORIZONTAL_INSET = 16.dp
private val DOCK_BOTTOM_MARGIN = 8.dp
private val DOCK_SCRIM_TOP_FADE = 24.dp
private val DOCK_INNER_PADDING = 5.dp
private val DOCK_EXTRA_CLEARANCE = 84.dp

@Composable
internal fun HomeTabDeck(
    pagerState: PagerState,
    openAsksCount: Int,
    onSelectTab: (HomeTab) -> Unit,
    modifier: Modifier = Modifier,
    onNewChat: (() -> Unit)? = null,
    pageContent: @Composable (HomeTab) -> Unit,
) {
    val density = LocalDensity.current
    val reduced = SikemuxTheme.reducedMotion
    val imeVisible = WindowInsets.ime.getBottom(density) > 0
    val navBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    val clearance = if (imeVisible) 0.dp else DOCK_EXTRA_CLEARANCE + navBottom
    val parentActive = LocalAnimationsActive.current
    val fadeDuration = if (reduced) 0 else SikemuxMotion.DUR_2_MS

    Box(modifier = modifier.fillMaxSize()) {
        CompositionLocalProvider(LocalBottomBarClearance provides clearance) {
            HorizontalPager(
                state = pagerState,
                beyondViewportPageCount = HomeTab.entries.size - 1,
                userScrollEnabled = false,
                modifier = Modifier.fillMaxSize(),
            ) { page ->
                val pageActive = parentActive && (pagerState.currentPage == page || pagerState.isScrollInProgress)
                CompositionLocalProvider(LocalAnimationsActive provides pageActive) {
                    pageContent(HomeTab.entries[page])
                }
            }
        }

        AnimatedVisibility(
            visible = !imeVisible,
            enter =
                fadeIn(tween(fadeDuration)) +
                    slideInVertically(tween(fadeDuration)) { if (reduced) 0 else it / 2 },
            exit =
                fadeOut(tween(fadeDuration)) +
                    slideOutVertically(tween(fadeDuration)) { if (reduced) 0 else it / 2 },
            modifier = Modifier.align(Alignment.BottomCenter).fillMaxWidth(),
        ) {
            HomeFloatingDock(
                selectedTab = HomeTab.entries[pagerState.currentPage],
                openAsksCount = openAsksCount,
                indicatorPosition = { pagerState.currentPage + pagerState.currentPageOffsetFraction },
                onSelect = onSelectTab,
                onNewChat = onNewChat,
            )
        }
    }
}

@Composable
fun HomeFloatingDock(
    selectedTab: HomeTab,
    openAsksCount: Int,
    indicatorPosition: () -> Float,
    onSelect: (HomeTab) -> Unit,
    modifier: Modifier = Modifier,
    onNewChat: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val tabCount = HomeTab.entries.size
    val pillSurface = palette.raised.copy(alpha = if (palette.isLight) 0.96f else 0.92f)
    val pillBorder = if (palette.isLight) palette.borderStrong else Color.White.copy(alpha = 0.11f)
    val scrimBrush =
        remember(palette.ground) {
            Brush.verticalGradient(
                0f to Color.Transparent,
                0.52f to palette.ground.copy(alpha = 0.84f),
                1f to palette.ground.copy(alpha = 0.96f),
            )
        }

    Box(
        contentAlignment = Alignment.BottomCenter,
        modifier =
            modifier
                .fillMaxWidth()
                .background(scrimBrush)
                .navigationBarsPadding()
                .padding(
                    start = DOCK_HORIZONTAL_INSET,
                    end = DOCK_HORIZONTAL_INSET,
                    top = DOCK_SCRIM_TOP_FADE,
                    bottom = DOCK_BOTTOM_MARGIN,
                ),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(DOCK_ORB_GAP),
            modifier = Modifier.widthIn(max = DOCK_MAX_WIDTH).fillMaxWidth(),
        ) {
            BoxWithConstraints(
                modifier =
                    Modifier
                        .weight(1f)
                        .height(DOCK_HEIGHT)
                        .shadow(
                            elevation = 14.dp,
                            shape = CircleShape,
                            ambientColor = Color.Black.copy(alpha = if (palette.isLight) 0.16f else 0.45f),
                            spotColor = Color.Black.copy(alpha = if (palette.isLight) 0.22f else 0.65f),
                        )
                        .clip(CircleShape)
                        .background(pillSurface)
                        .border(1.dp, pillBorder, CircleShape)
                        .padding(DOCK_INNER_PADDING),
            ) {
                val segmentWidth = maxWidth / tabCount
                Box(
                    modifier =
                        Modifier
                            .graphicsLayer {
                                val clamped = indicatorPosition().coerceIn(0f, (tabCount - 1).toFloat())
                                translationX = clamped * segmentWidth.toPx()
                            }
                            .width(segmentWidth)
                            .fillMaxHeight()
                            .clip(CircleShape)
                            .background(palette.active),
                )

                Row(modifier = Modifier.fillMaxSize()) {
                    HomeTab.entries.forEach { tab ->
                        val isSelected = tab == selectedTab
                        DockTabItem(
                            tab = tab,
                            selected = isSelected,
                            badgeCount = if (tab == HomeTab.Asks) openAsksCount else 0,
                            badgeRingColor = palette.raised,
                            onClick = {
                                if (!isSelected) haptics.tabSwitch()
                                onSelect(tab)
                            },
                            modifier = Modifier.weight(1f).fillMaxHeight(),
                        )
                    }
                }
            }

            if (onNewChat != null) {
                NewChatOrb(
                    onClick = {
                        haptics.select()
                        onNewChat()
                    },
                )
            }
        }
    }
}

@Composable
private fun NewChatOrb(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = if (pressed && !reduced) 0.92f else 1f,
        animationSpec = if (reduced) snap() else spring(dampingRatio = 0.72f, stiffness = 700f),
        label = "new-chat-orb-scale",
    )
    val pressAlpha by animateFloatAsState(
        targetValue = if (pressed) 0.84f else 1f,
        animationSpec = tween(if (reduced) 0 else 110),
        label = "new-chat-orb-alpha",
    )
    val orbBrush =
        remember(palette.isLight, palette.raised, palette.ground, palette.ink) {
            if (palette.isLight) {
                Brush.verticalGradient(
                    listOf(
                        palette.raised.copy(alpha = 0.98f),
                        palette.raised.mixedWith(palette.ground, 0.7f).copy(alpha = 0.96f),
                    ),
                )
            } else {
                Brush.verticalGradient(
                    listOf(
                        palette.raised.mixedWith(palette.ink, 0.92f).copy(alpha = 0.96f),
                        palette.raised.copy(alpha = 0.94f),
                    ),
                )
            }
        }
    val orbBorder = if (palette.isLight) palette.borderStrong else Color.White.copy(alpha = 0.16f)

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(DOCK_HEIGHT)
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                    alpha = pressAlpha
                }
                .shadow(
                    elevation = 14.dp,
                    shape = CircleShape,
                    ambientColor = Color.Black.copy(alpha = if (palette.isLight) 0.16f else 0.45f),
                    spotColor = Color.Black.copy(alpha = if (palette.isLight) 0.22f else 0.65f),
                )
                .clip(CircleShape)
                .background(orbBrush)
                .border(1.dp, orbBorder, CircleShape)
                .clickable(
                    role = Role.Button,
                    interactionSource = interactionSource,
                    indication = null,
                    onClick = onClick,
                )
                .semantics { contentDescription = "New chat" },
    ) {
        BrandMark(
            vector = PhoneIcons.Plus,
            size = 22.dp,
            tint = palette.ink,
        )
    }
}

@Composable
private fun DockTabItem(
    tab: HomeTab,
    selected: Boolean,
    badgeCount: Int,
    badgeRingColor: Color,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val itemColor = if (selected) palette.accent else palette.tertiary
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(2.dp, Alignment.CenterVertically),
        modifier =
            modifier
                .clip(CircleShape)
                .clickable(
                    role = Role.Tab,
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onClick,
                )
                .semantics { this.selected = selected },
    ) {
        Box(contentAlignment = Alignment.Center) {
            BrandMark(
                vector = tab.icon(),
                size = 19.dp,
                tint = itemColor,
            )
            if (badgeCount > 0) {
                AsksCountBadge(
                    count = badgeCount,
                    ringColor = badgeRingColor,
                    modifier = Modifier.align(Alignment.TopEnd).offset(x = 9.dp, y = (-5).dp),
                )
            }
        }
        Text(
            text = tab.label,
            style = typography.ui(10f, if (selected) FontWeight.SemiBold else FontWeight.Medium),
            color = itemColor,
            maxLines = 1,
            softWrap = false,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun AsksCountBadge(
    count: Int,
    ringColor: Color,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val text = if (count > 99) "99+" else count.toString()
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .defaultMinSize(minWidth = 16.dp)
                .height(15.dp)
                .clip(CircleShape)
                .background(palette.warn)
                .border(1.5.dp, ringColor, CircleShape)
                .padding(horizontal = 4.dp),
    ) {
        Text(
            text = text,
            style = typography.ui(9.5f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
            color = palette.ground,
            maxLines = 1,
            softWrap = false,
        )
    }
}

private fun HomeTab.icon(): ImageVector =
    when (this) {
        HomeTab.Agents -> PhoneIcons.Agents
        HomeTab.Asks -> PhoneIcons.Bell
        HomeTab.Artifacts -> PhoneIcons.Presentation
    }

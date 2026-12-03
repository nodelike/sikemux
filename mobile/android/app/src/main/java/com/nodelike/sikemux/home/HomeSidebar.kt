package com.nodelike.sikemux.home

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.PauseBackdropEffect
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

private const val DRAWER_WIDTH_FRACTION = 0.82f
private val DRAWER_MAX_WIDTH = 340.dp
private val DRAWER_EDGE_HIT_WIDTH = 26.dp
private const val DRAWER_SURFACE_BLEND = 0.35f
private const val DRAWER_ANIM_MS = 320
private val DRAWER_GLIDE = CubicBezierEasing(0.22f, 0.9f, 0.24f, 1f)

@Immutable
internal data class HomeSidebarActions(
    val onOpenChange: (Boolean) -> Unit,
    val onSelectTab: (HomeTab) -> Unit,
    val onSelectProject: (String?) -> Unit,
    val onSelectHost: (String?) -> Unit,
    val onNewChat: (() -> Unit)?,
    val onOpenAgent: (core: String, agentId: String) -> Unit,
    val onOpenHosts: () -> Unit,
    val onOpenSettings: () -> Unit,
)

@Composable
internal fun HomeSidebarOverlay(
    open: Boolean,
    activeTab: HomeTab,
    data: HomeSidebarData,
    hub: Hub,
    gestureEnabled: Boolean,
    backEnabled: Boolean,
    actions: HomeSidebarActions,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val progress = remember { Animatable(if (open) 1f else 0f) }
    var searchOpen by remember { mutableStateOf(false) }
    var searchQuery by remember { mutableStateOf("") }

    LaunchedEffect(open, reduced) {
        if (!open) {
            searchOpen = false
            searchQuery = ""
        }
        val target = if (open) 1f else 0f
        if (progress.value != target) {
            progress.animateTo(target, animationSpec = drawerAnimationSpec(reduced))
        }
    }

    PauseBackdropEffect(active = open || progress.value > 0.01f)
    BackHandler(enabled = backEnabled && open) {
        haptics.tabSwitch()
        if (searchOpen) {
            searchQuery = ""
            searchOpen = false
        } else {
            actions.onOpenChange(false)
        }
    }

    fun settle(
        velocityPx: Float,
        currentlyOpen: Boolean,
    ) {
        val shouldOpen = shouldOpenAfterDrag(velocityPx, progress.value)
        if (shouldOpen != currentlyOpen) {
            haptics.tabSwitch()
            actions.onOpenChange(shouldOpen)
        }
        scope.launch {
            progress.animateTo(if (shouldOpen) 1f else 0f, animationSpec = drawerAnimationSpec(reduced))
        }
    }

    BoxWithConstraints(modifier = modifier.fillMaxSize()) {
        val drawerWidthDp = (maxWidth * DRAWER_WIDTH_FRACTION).coerceAtMost(DRAWER_MAX_WIDTH)
        val drawerWidthPx = with(density) { drawerWidthDp.toPx() }.coerceAtLeast(1f)
        val edgeHitPx = with(density) { DRAWER_EDGE_HIT_WIDTH.toPx() }
        val snapDelta: (Float) -> Unit = { delta ->
            scope.launch { progress.snapTo((progress.value + delta / drawerWidthPx).coerceIn(0f, 1f)) }
        }

        Box(
            modifier =
                Modifier
                    .fillMaxSize()
                    .sidebarEdgeDrag(
                        enabled = gestureEnabled && !open,
                        edgeHitPx = edgeHitPx,
                        drawerWidthPx = drawerWidthPx,
                        onDragDelta = snapDelta,
                        onDragEnd = { velocity -> settle(velocity, false) },
                    ),
        ) {
            content()
        }

        val currentProgress = progress.value
        if (open || currentProgress > 0.001f) {
            HomeSidebarDrawerLayer(
                drawerWidthDp = drawerWidthDp,
                drawerWidthPx = drawerWidthPx,
                progress = currentProgress,
                activeTab = activeTab,
                data = data,
                hub = hub,
                searchOpen = searchOpen,
                searchQuery = searchQuery,
                onSearchOpenChange = { next ->
                    searchOpen = next
                    if (!next) searchQuery = ""
                },
                onSearchQueryChange = { searchQuery = it },
                onDragDelta = snapDelta,
                onDragEnd = { velocity -> settle(velocity, open) },
                actions = actions,
            )
        }
    }
}

private fun drawerAnimationSpec(reduced: Boolean) =
    if (reduced) snap<Float>() else tween<Float>(DRAWER_ANIM_MS, easing = DRAWER_GLIDE)

@Composable
private fun HomeSidebarDrawerLayer(
    drawerWidthDp: Dp,
    drawerWidthPx: Float,
    progress: Float,
    activeTab: HomeTab,
    data: HomeSidebarData,
    hub: Hub,
    searchOpen: Boolean,
    searchQuery: String,
    onSearchOpenChange: (Boolean) -> Unit,
    onSearchQueryChange: (String) -> Unit,
    onDragDelta: (Float) -> Unit,
    onDragEnd: (Float) -> Unit,
    actions: HomeSidebarActions,
) {
    val haptics = LocalHaptics.current
    Box(modifier = Modifier.fillMaxSize().zIndex(8f)) {
        SidebarScrim(
            progress = progress,
            onDismiss = {
                haptics.tabSwitch()
                actions.onOpenChange(false)
            },
            onDragDelta = onDragDelta,
            onDragEnd = onDragEnd,
        )

        HomeSidebarPanel(
            widthDp = drawerWidthDp,
            offsetPx = ((progress - 1f) * drawerWidthPx).roundToInt(),
            activeTab = activeTab,
            data = data,
            hub = hub,
            searchOpen = searchOpen,
            searchQuery = searchQuery,
            onSearchOpenChange = onSearchOpenChange,
            onSearchQueryChange = onSearchQueryChange,
            onDragDelta = onDragDelta,
            onDragEnd = onDragEnd,
            actions = actions,
            modifier = Modifier.align(Alignment.CenterStart),
        )
    }
}

@Composable
private fun HomeSidebarPanel(
    widthDp: Dp,
    offsetPx: Int,
    activeTab: HomeTab,
    data: HomeSidebarData,
    hub: Hub,
    searchOpen: Boolean,
    searchQuery: String,
    onSearchOpenChange: (Boolean) -> Unit,
    onSearchQueryChange: (String) -> Unit,
    onDragDelta: (Float) -> Unit,
    onDragEnd: (Float) -> Unit,
    actions: HomeSidebarActions,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val surface =
        remember(palette.ground, palette.raised) {
            lerp(palette.ground, palette.raised, DRAWER_SURFACE_BLEND)
        }
    val borderColor = palette.borderStrong.copy(alpha = 0.72f)
    val nowMs = remember(searchOpen, searchQuery) { System.currentTimeMillis() }

    Column(
        modifier =
            modifier
                .fillMaxHeight()
                .width(widthDp)
                .offset { IntOffset(offsetPx, 0) }
                .background(surface)
                .drawBehind {
                    drawLine(
                        color = borderColor,
                        start = Offset(size.width - 0.5f, 0f),
                        end = Offset(size.width - 0.5f, size.height),
                        strokeWidth = 1.dp.toPx(),
                    )
                }
                .draggable(
                    orientation = Orientation.Horizontal,
                    state = rememberDraggableState(onDragDelta),
                    onDragStopped = { velocity -> onDragEnd(velocity) },
                )
                .statusBarsPadding()
                .imePadding(),
    ) {
        SidebarHeader(
            searchOpen = searchOpen,
            searchQuery = searchQuery,
            surface = surface,
            onOpenSearch = {
                haptics.tabSwitch()
                onSearchOpenChange(true)
            },
            onQueryChange = onSearchQueryChange,
            onCloseSearch = {
                haptics.tabSwitch()
                onSearchOpenChange(false)
            },
        )

        if (searchOpen) {
            HomeSidebarSearchBody(
                query = searchQuery,
                data = data,
                hub = hub,
                nowMs = nowMs,
                onSelectProject = { key ->
                    haptics.tabSwitch()
                    actions.onSelectProject(key)
                    onSearchOpenChange(false)
                },
                onOpenAgent = { core, agentId ->
                    haptics.tabSwitch()
                    actions.onOpenChange(false)
                    actions.onOpenAgent(core, agentId)
                },
                modifier = Modifier.weight(1f),
            )
        } else {
            HomeSidebarNormalBody(
                activeTab = activeTab,
                data = data,
                actions = actions,
                modifier = Modifier.weight(1f),
            )
        }

        SidebarFooter(
            surface = surface,
            totalAsksCount = data.totalAsksCount,
            canNewChat = actions.onNewChat != null,
            onNewChat = {
                val callback = actions.onNewChat ?: return@SidebarFooter
                haptics.tabSwitch()
                actions.onOpenChange(false)
                callback()
            },
            onOpenAsks = {
                haptics.tabSwitch()
                actions.onSelectProject(null)
                actions.onSelectTab(HomeTab.Asks)
                actions.onOpenChange(false)
            },
            onOpenSettings = {
                haptics.tabSwitch()
                actions.onOpenChange(false)
                actions.onOpenSettings()
            },
        )
    }
}

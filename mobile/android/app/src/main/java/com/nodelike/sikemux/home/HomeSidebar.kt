package com.nodelike.sikemux.home

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitHorizontalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.horizontalDrag
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import com.nodelike.sikemux.design.PauseBackdropEffect
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

private const val DRAWER_WIDTH_FRACTION = 0.82f
private val DRAWER_MAX_WIDTH = 340.dp
private val DRAWER_EDGE_HIT_WIDTH = 26.dp
private const val DRAWER_SCRIM_ALPHA = 0.62f
private const val DRAWER_SURFACE_BLEND = 0.35f
private const val DRAWER_SNAP_THRESHOLD = 0.35f
private const val DRAWER_FLING_VELOCITY_PX = 750f
private const val DRAWER_ANIM_MS = 320
private const val VELOCITY_SCALE = 60f
private val DRAWER_GLIDE = CubicBezierEasing(0.22f, 0.9f, 0.24f, 1f)

@Composable
internal fun HomeSidebarOverlay(
    open: Boolean,
    activeTab: HomeTab,
    data: HomeSidebarData,
    gestureEnabled: Boolean,
    backEnabled: Boolean,
    onOpenChange: (Boolean) -> Unit,
    onSelectTab: (HomeTab) -> Unit,
    onSelectProject: (String?) -> Unit,
    onOpenHosts: () -> Unit,
    onOpenSettings: () -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val progress = remember { Animatable(if (open) 1f else 0f) }

    LaunchedEffect(open, reduced) {
        val target = if (open) 1f else 0f
        if (progress.value != target) {
            val spec = if (reduced) snap() else tween<Float>(DRAWER_ANIM_MS, easing = DRAWER_GLIDE)
            progress.animateTo(target, animationSpec = spec)
        }
    }

    PauseBackdropEffect(active = open || progress.value > 0.01f)
    BackHandler(enabled = backEnabled && open) {
        haptics.tabSwitch()
        onOpenChange(false)
    }

    fun settle(
        velocityPx: Float,
        currentlyOpen: Boolean,
    ) {
        val shouldOpen = shouldOpenAfterDrag(velocityPx, progress.value)
        if (shouldOpen != currentlyOpen) {
            haptics.tabSwitch()
            onOpenChange(shouldOpen)
        }
        scope.launch {
            val target = if (shouldOpen) 1f else 0f
            val spec = if (reduced) snap() else tween<Float>(DRAWER_ANIM_MS, easing = DRAWER_GLIDE)
            progress.animateTo(target, animationSpec = spec)
        }
    }

    BoxWithConstraints(modifier = modifier.fillMaxSize()) {
        val drawerWidthDp = (maxWidth * DRAWER_WIDTH_FRACTION).coerceAtMost(DRAWER_MAX_WIDTH)
        val drawerWidthPx = with(density) { drawerWidthDp.toPx() }.coerceAtLeast(1f)
        val edgeHitPx = with(density) { DRAWER_EDGE_HIT_WIDTH.toPx() }

        Box(
            modifier =
                Modifier
                    .fillMaxSize()
                    .sidebarEdgeDrag(
                        enabled = gestureEnabled && !open,
                        edgeHitPx = edgeHitPx,
                        drawerWidthPx = drawerWidthPx,
                        onDragDelta = { delta ->
                            scope.launch {
                                progress.snapTo((progress.value + delta / drawerWidthPx).coerceIn(0f, 1f))
                            }
                        },
                        onDragEnd = { velocity -> settle(velocity, false) },
                    ),
        ) {
            content()
        }

        val currentProgress = progress.value
        if (open || currentProgress > 0.001f) {
            SidebarScrim(
                progress = currentProgress,
                onDismiss = {
                    haptics.tabSwitch()
                    onOpenChange(false)
                },
                onDragDelta = { delta ->
                    scope.launch { progress.snapTo((progress.value + delta / drawerWidthPx).coerceIn(0f, 1f)) }
                },
                onDragEnd = { velocity -> settle(velocity, open) },
                modifier = Modifier.zIndex(8f),
            )

            HomeSidebarPanel(
                widthDp = drawerWidthDp,
                offsetPx = ((currentProgress - 1f) * drawerWidthPx).roundToInt(),
                activeTab = activeTab,
                data = data,
                onDragDelta = { delta ->
                    scope.launch { progress.snapTo((progress.value + delta / drawerWidthPx).coerceIn(0f, 1f)) }
                },
                onDragEnd = { velocity -> settle(velocity, open) },
                onSelectTab = { tab ->
                    haptics.tabSwitch()
                    onSelectTab(tab)
                    onOpenChange(false)
                },
                onSelectProject = { key ->
                    haptics.tabSwitch()
                    onSelectProject(key)
                    onOpenChange(false)
                },
                onOpenHosts = {
                    haptics.tabSwitch()
                    onOpenChange(false)
                    onOpenHosts()
                },
                onOpenSettings = {
                    haptics.tabSwitch()
                    onOpenChange(false)
                    onOpenSettings()
                },
                modifier = Modifier.align(Alignment.CenterStart).zIndex(9f),
            )
        }
    }
}

@Composable
private fun HomeSidebarPanel(
    widthDp: Dp,
    offsetPx: Int,
    activeTab: HomeTab,
    data: HomeSidebarData,
    onDragDelta: (Float) -> Unit,
    onDragEnd: (Float) -> Unit,
    onSelectTab: (HomeTab) -> Unit,
    onSelectProject: (String?) -> Unit,
    onOpenHosts: () -> Unit,
    onOpenSettings: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val surface =
        remember(palette.ground, palette.raised) {
            lerp(palette.ground, palette.raised, DRAWER_SURFACE_BLEND)
        }
    val borderColor = palette.borderStrong.copy(alpha = 0.72f)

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
                .statusBarsPadding(),
    ) {
        SidebarHeader()

        SidebarNavSection(
            activeTab = activeTab,
            agentsCount = data.agentsCount,
            asksCount = data.asksCount,
            artifactsCount = data.artifactsCount,
            onSelectTab = onSelectTab,
        )

        SidebarProjectsLabel()

        Column(
            modifier =
                Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(bottom = SikemuxSpace.s3),
        ) {
            SidebarAllProjectsRow(
                selected = data.selectedProjectKey == null,
                count = data.agentsCount,
                onClick = { onSelectProject(null) },
            )
            data.projects.forEach { project ->
                SidebarProjectRow(
                    project = project,
                    selected = data.selectedProjectKey == project.key,
                    onClick = { onSelectProject(project.key) },
                )
            }
        }

        SidebarFooter(
            hostsSummary = data.hostsSummary,
            onOpenHosts = onOpenHosts,
            onOpenSettings = onOpenSettings,
        )
    }
}

private fun shouldOpenAfterDrag(
    velocityPx: Float,
    progress: Float,
): Boolean =
    when {
        velocityPx > DRAWER_FLING_VELOCITY_PX -> true
        velocityPx < -DRAWER_FLING_VELOCITY_PX -> false
        else -> progress > DRAWER_SNAP_THRESHOLD
    }

private fun Modifier.sidebarEdgeDrag(
    enabled: Boolean,
    edgeHitPx: Float,
    drawerWidthPx: Float,
    onDragDelta: (Float) -> Unit,
    onDragEnd: (Float) -> Unit,
): Modifier =
    if (!enabled) {
        this
    } else {
        pointerInput(edgeHitPx, drawerWidthPx) {
            awaitEachGesture {
                val down = awaitFirstDown(requireUnconsumed = false)
                if (down.position.x > edgeHitPx) return@awaitEachGesture
                var lastVelocity = 0f
                var opened = false
                val drag =
                    awaitHorizontalTouchSlopOrCancellation(down.id) { change, over ->
                        if (over > 0f) {
                            opened = true
                            change.consume()
                            lastVelocity = over * VELOCITY_SCALE
                            onDragDelta(over)
                        }
                    }
                if (drag != null && opened) {
                    horizontalDrag(drag.id) { change ->
                        val delta = change.positionChange().x
                        change.consume()
                        lastVelocity = delta * VELOCITY_SCALE
                        onDragDelta(delta)
                    }
                    onDragEnd(lastVelocity)
                }
            }
        }
    }

@Composable
private fun SidebarScrim(
    progress: Float,
    onDismiss: () -> Unit,
    onDragDelta: (Float) -> Unit,
    onDragEnd: (Float) -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier =
            modifier
                .fillMaxSize()
                .background(Color.Black.copy(alpha = DRAWER_SCRIM_ALPHA * progress))
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onDismiss,
                )
                .draggable(
                    orientation = Orientation.Horizontal,
                    state = rememberDraggableState(onDragDelta),
                    onDragStopped = { velocity -> onDragEnd(velocity) },
                ),
    )
}

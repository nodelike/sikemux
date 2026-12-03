package com.nodelike.sikemux.home

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlin.math.abs

private val REVEAL_WIDTH = 76.dp
private val MIN_CONFIRM_THRESHOLD = 108.dp
private val MAX_CONFIRM_THRESHOLD = 156.dp
private val EXTRA_PULL = 36.dp
private const val CONFIRM_WIDTH_RATIO = 0.34f
private const val HORIZONTAL_LOCK_RATIO = 1.15f

@Composable
internal fun SwipeToCloseAgentRow(
    rowKey: String,
    enabled: Boolean,
    revealed: Boolean,
    onRevealChange: (Boolean) -> Unit,
    onRequestClose: () -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    if (!enabled) {
        content()
        return
    }

    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()

    val offsetX = remember(rowKey) { Animatable(0f) }
    var rowWidthPx by remember(rowKey) { mutableFloatStateOf(0f) }
    var dragging by remember(rowKey) { mutableStateOf(false) }
    var armed by remember(rowKey) { mutableStateOf(false) }

    val revealWidthPx = with(density) { REVEAL_WIDTH.toPx() }
    val minConfirmPx = with(density) { MIN_CONFIRM_THRESHOLD.toPx() }
    val maxConfirmPx = with(density) { MAX_CONFIRM_THRESHOLD.toPx() }
    val extraPullPx = with(density) { EXTRA_PULL.toPx() }
    val confirmThresholdPx = (rowWidthPx * CONFIRM_WIDTH_RATIO).coerceIn(minConfirmPx, maxConfirmPx)
    val maxPullPx = (confirmThresholdPx + extraPullPx).coerceAtMost(rowWidthPx.coerceAtLeast(confirmThresholdPx))

    val latestOnRevealChange by rememberUpdatedState(onRevealChange)
    val latestOnRequestClose by rememberUpdatedState(onRequestClose)
    val latestConfirmThreshold by rememberUpdatedState(confirmThresholdPx)
    val latestMaxPull by rememberUpdatedState(maxPullPx)

    LaunchedEffect(revealed, dragging, reduced) {
        if (dragging) return@LaunchedEffect
        val target = if (revealed) -revealWidthPx else 0f
        if (abs(offsetX.value - target) > 0.5f) {
            offsetX.animateTo(target, animationSpec = SikemuxMotion.snappy(reduced))
        }
    }

    val pulledPx = (-offsetX.value).coerceAtLeast(0f)
    val rowShape = RoundedCornerShape(SikemuxRadius.rowPress)
    val iconScale by animateFloatAsState(
        targetValue = if (armed) 1.12f else 0.88f + 0.12f * (pulledPx / revealWidthPx).coerceIn(0f, 1f),
        animationSpec = SikemuxMotion.tactile(reduced),
        label = "swipeCloseIconScale",
    )

    Box(
        modifier =
            modifier
                .fillMaxWidth()
                .onSizeChanged { rowWidthPx = it.width.toFloat() }
                .clip(rowShape)
                .pointerInput(rowKey, revealWidthPx) {
                    detectEndToStartSwipe(
                        currentOffset = { offsetX.value },
                        onStart = {
                            dragging = true
                            latestOnRevealChange(true)
                        },
                        onDelta = { dx ->
                            val next = clampSwipeOffset(offsetX.value + dx, latestMaxPull)
                            scope.launch { offsetX.snapTo(next) }
                            val crossed = -next >= latestConfirmThreshold
                            if (crossed && !armed) {
                                armed = true
                                haptics.swipeThreshold()
                            } else if (!crossed && armed) {
                                armed = false
                            }
                        },
                        onEnd = { velocityX ->
                            dragging = false
                            armed = false
                            settleSwipeRelease(
                                scope = scope,
                                offsetX = offsetX,
                                velocityX = velocityX,
                                revealWidthPx = revealWidthPx,
                                confirmThresholdPx = latestConfirmThreshold,
                                reduced = reduced,
                                onRevealChange = latestOnRevealChange,
                                onRequestClose = latestOnRequestClose,
                            )
                        },
                    )
                },
    ) {
        if (pulledPx > 0.5f) {
            SwipeCloseActionPill(
                pulledPx = pulledPx,
                revealWidthPx = revealWidthPx,
                iconScale = iconScale,
                rowShape = rowShape,
                dangerColor = palette.danger,
                onClick = {
                    haptics.tabSwitch()
                    latestOnRequestClose()
                },
                modifier = Modifier.matchParentSize(),
            )
        }

        Box(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .graphicsLayer { translationX = offsetX.value },
        ) {
            content()
            if (revealed && !dragging) {
                Box(
                    modifier =
                        Modifier
                            .matchParentSize()
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                                onClick = { latestOnRevealChange(false) },
                            ),
                )
            }
        }
    }
}

@Composable
private fun SwipeCloseActionPill(
    pulledPx: Float,
    revealWidthPx: Float,
    iconScale: Float,
    rowShape: RoundedCornerShape,
    dangerColor: Color,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val density = LocalDensity.current
    val fillAlpha = 0.86f + 0.14f * (pulledPx / revealWidthPx).coerceIn(0f, 1f)
    val iconAlpha = (pulledPx / (revealWidthPx * 0.5f)).coerceIn(0f, 1f)
    Box(modifier = modifier) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .align(Alignment.CenterEnd)
                    .width(with(density) { pulledPx.toDp() })
                    .fillMaxHeight()
                    .clip(rowShape)
                    .background(dangerColor.copy(alpha = fillAlpha))
                    .semantics { contentDescription = "Close agent" }
                    .clickable(role = Role.Button, onClick = onClick),
        ) {
            BrandMark(
                vector = PhoneIcons.Trash,
                size = 18.dp,
                tint = Color.White,
                modifier = Modifier.alpha(iconAlpha).scale(iconScale),
            )
        }
    }
}

private fun settleSwipeRelease(
    scope: CoroutineScope,
    offsetX: Animatable<Float, *>,
    velocityX: Float,
    revealWidthPx: Float,
    confirmThresholdPx: Float,
    reduced: Boolean,
    onRevealChange: (Boolean) -> Unit,
    onRequestClose: () -> Unit,
) {
    val outcome =
        resolveSwipeRelease(
            offsetPx = offsetX.value,
            velocityX = velocityX,
            revealWidthPx = revealWidthPx,
            confirmThresholdPx = confirmThresholdPx,
        )
    val targetOffset = if (outcome == SwipeReleaseOutcome.SnapClosed) 0f else -revealWidthPx
    scope.launch { offsetX.animateTo(targetOffset, SikemuxMotion.snappy(reduced)) }
    when (outcome) {
        SwipeReleaseOutcome.ConfirmClose -> onRequestClose()
        SwipeReleaseOutcome.RevealAction -> onRevealChange(true)
        SwipeReleaseOutcome.SnapClosed -> onRevealChange(false)
    }
}

private enum class DragLockState {
    Undecided,
    Locked,
    Abort,
}

private fun classifyDragLock(
    totalX: Float,
    totalY: Float,
    touchSlop: Float,
    currentOffset: Float,
): DragLockState =
    when {
        abs(totalY) > touchSlop && abs(totalY) >= abs(totalX) -> DragLockState.Abort
        abs(totalX) <= touchSlop || abs(totalX) <= abs(totalY) * HORIZONTAL_LOCK_RATIO -> DragLockState.Undecided
        totalX < 0f || currentOffset < -1f -> DragLockState.Locked
        else -> DragLockState.Abort
    }

private suspend fun PointerInputScope.detectEndToStartSwipe(
    currentOffset: () -> Float,
    onStart: () -> Unit,
    onDelta: (Float) -> Unit,
    onEnd: (Float) -> Unit,
) {
    val touchSlop = viewConfiguration.touchSlop
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
        var totalX = 0f
        var totalY = 0f
        var locked = false
        var tracking = true
        val velocity = VelocityTracker()
        velocity.addPosition(down.uptimeMillis, down.position)

        while (tracking) {
            val event = awaitPointerEvent(PointerEventPass.Initial)
            val change = event.changes.firstOrNull { it.id == down.id }
            if (change == null || !change.pressed) {
                if (locked) {
                    change?.consume()
                    onEnd(velocity.calculateVelocity().x)
                }
                tracking = false
            } else if (locked) {
                val delta = change.positionChange()
                change.consume()
                velocity.addPosition(change.uptimeMillis, change.position)
                if (delta.x != 0f) onDelta(delta.x)
            } else if (change.isConsumed) {
                tracking = false
            } else {
                val delta = change.positionChange()
                totalX += delta.x
                totalY += delta.y
                when (classifyDragLock(totalX, totalY, touchSlop, currentOffset())) {
                    DragLockState.Abort -> tracking = false
                    DragLockState.Undecided -> Unit
                    DragLockState.Locked -> {
                        locked = true
                        onStart()
                        change.consume()
                        velocity.addPosition(change.uptimeMillis, change.position)
                        onDelta(totalX)
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun CloseAgentConfirmSheet(
    target: CloseAgentTarget,
    onDismiss: () -> Unit,
    onConfirm: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography

    SikemuxSheet(onDismissRequest = onDismiss) {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.fillMaxWidth()) {
            Text(
                text = target.confirmTitle,
                style = typography.heading,
                color = palette.ink,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = target.confirmBody,
                style = typography.ui(14f),
                color = palette.tertiary,
            )
            Spacer(modifier = Modifier.height(4.dp))
            ActionButton(
                title = "Close",
                kind = ButtonKind.Danger,
                leadingIcon = { BrandMark(vector = PhoneIcons.Trash, size = 16.dp, tint = palette.danger) },
                onClick = onConfirm,
            )
            ActionButton(title = "Cancel", kind = ButtonKind.Neutral, onClick = onDismiss)
        }
    }
}

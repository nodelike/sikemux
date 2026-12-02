package com.nodelike.sikemux.home

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private val FAB_SIZE = 56.dp
private val ASKS_PILL_HEIGHT = 44.dp
private val ASKS_PILL_SHAPE = RoundedCornerShape(22.dp)
private val CORNER_GAP = 10.dp
private val CORNER_END_PADDING = 16.dp
private val CORNER_BOTTOM_PADDING = 12.dp
private val BOTTOM_FADE_HEIGHT = 108.dp
private val CORNER_CLEARANCE_EXTRA = 92.dp
private val AMBER_DARK_SURFACE = Color(0xFF1C1811)
private val CORNER_GLIDE = CubicBezierEasing(0.22f, 0.9f, 0.24f, 1f)
private const val PILL_ENTER_MS = 280
private const val PILL_EXIT_MS = 180

@Composable
internal fun rememberHomeCornerClearance(): Dp {
    val navBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    return navBottom + CORNER_CLEARANCE_EXTRA
}

@Composable
internal fun HomeCornerOverlay(
    pendingAsks: Int,
    onAsksTab: Boolean,
    onToggleAsks: () -> Unit,
    onNewChat: (() -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val fadeBrush =
        remember(palette.ground) {
            Brush.verticalGradient(
                colorStops =
                    arrayOf(
                        0f to Color.Transparent,
                        0.55f to palette.ground.copy(alpha = 0.72f),
                        0.88f to palette.ground,
                        1f to palette.ground,
                    ),
            )
        }

    Box(modifier = modifier.fillMaxSize()) {
        Box(
            modifier =
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .height(BOTTOM_FADE_HEIGHT)
                    .background(fadeBrush),
        )

        Row(
            horizontalArrangement = Arrangement.spacedBy(CORNER_GAP),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .align(Alignment.BottomEnd)
                    .navigationBarsPadding()
                    .padding(end = CORNER_END_PADDING, bottom = CORNER_BOTTOM_PADDING),
        ) {
            AnimatedVisibility(
                visible = pendingAsks > 0,
                enter =
                    if (reduced) {
                        fadeIn(snap())
                    } else {
                        fadeIn(tween(PILL_ENTER_MS, easing = CORNER_GLIDE)) +
                            slideInHorizontally(tween(PILL_ENTER_MS, easing = CORNER_GLIDE)) { it / 3 } +
                            scaleIn(tween(PILL_ENTER_MS, easing = CORNER_GLIDE), initialScale = 0.92f)
                    },
                exit =
                    if (reduced) {
                        fadeOut(snap())
                    } else {
                        fadeOut(tween(PILL_EXIT_MS)) +
                            slideOutHorizontally(tween(PILL_EXIT_MS)) { it / 3 } +
                            scaleOut(tween(PILL_EXIT_MS), targetScale = 0.92f)
                    },
            ) {
                PendingAsksPill(
                    count = pendingAsks.coerceAtLeast(1),
                    active = onAsksTab,
                    onClick = onToggleAsks,
                )
            }

            if (onNewChat != null) {
                NewChatFab(onClick = onNewChat)
            }
        }
    }
}

@Composable
private fun PendingAsksPill(
    count: Int,
    active: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()

    val idleBackground =
        remember(palette.isLight, palette.raised, palette.warn) {
            if (palette.isLight) lerp(palette.raised, palette.warn, 0.14f) else AMBER_DARK_SURFACE
        }
    val background by animateColorAsState(
        targetValue = if (active) palette.warn else idleBackground,
        animationSpec = if (reduced) snap() else tween(SikemuxMotion.DUR_2_MS),
        label = "asksPillBg",
    )
    val contentColor by animateColorAsState(
        targetValue = if (active) palette.ground else palette.warn,
        animationSpec = if (reduced) snap() else tween(SikemuxMotion.DUR_2_MS),
        label = "asksPillFg",
    )
    val borderColor by animateColorAsState(
        targetValue = if (active) Color.Transparent else palette.warn.copy(alpha = 0.30f),
        animationSpec = if (reduced) snap() else tween(SikemuxMotion.DUR_2_MS),
        label = "asksPillBorder",
    )
    val scale by animateFloatAsState(
        targetValue = if (pressed) 0.96f else 1f,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "asksPillScale",
    )
    val label = if (count == 1) "1 ask" else "$count asks"

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier =
            Modifier
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .height(ASKS_PILL_HEIGHT)
                .shadow(
                    elevation = 10.dp,
                    shape = ASKS_PILL_SHAPE,
                    ambientColor = Color.Black.copy(alpha = 0.55f),
                    spotColor = Color.Black.copy(alpha = 0.65f),
                )
                .clip(ASKS_PILL_SHAPE)
                .background(background)
                .border(1.dp, borderColor, ASKS_PILL_SHAPE)
                .clickable(
                    interactionSource = interaction,
                    indication = null,
                    role = Role.Button,
                    onClick = {
                        haptics.tabSwitch()
                        onClick()
                    },
                )
                .semantics {
                    contentDescription = "$label waiting"
                    selected = active
                }
                .padding(start = 13.dp, end = 16.dp),
    ) {
        BrandMark(vector = PhoneIcons.Bell, size = 17.dp, tint = contentColor)
        Text(
            text = label,
            style =
                SikemuxTheme.typography.ui(14.5f, FontWeight.SemiBold).copy(
                    letterSpacing = (-0.1).sp,
                    fontFeatureSettings = "tnum",
                ),
            color = contentColor,
        )
    }
}

@Composable
private fun NewChatFab(onClick: () -> Unit) {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val scale by animateFloatAsState(
        targetValue = if (pressed) 0.93f else 1f,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "newChatFabScale",
    )
    val fillBrush =
        remember(palette.accent) {
            Brush.verticalGradient(
                listOf(
                    lerp(palette.accent, Color.White, 0.12f),
                    lerp(palette.accent, Color.Black, 0.08f),
                ),
            )
        }
    val sheenBrush =
        remember {
            Brush.verticalGradient(
                listOf(Color.White.copy(alpha = 0.36f), Color.Transparent),
            )
        }

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .size(FAB_SIZE)
                .shadow(
                    elevation = 14.dp,
                    shape = CircleShape,
                    ambientColor = palette.accent.copy(alpha = 0.55f),
                    spotColor = Color.Black.copy(alpha = 0.8f),
                )
                .clip(CircleShape)
                .background(fillBrush)
                .border(1.dp, sheenBrush, CircleShape)
                .clickable(
                    interactionSource = interaction,
                    indication = null,
                    role = Role.Button,
                    onClick = {
                        haptics.tabSwitch()
                        onClick()
                    },
                )
                .semantics { contentDescription = "New chat" },
    ) {
        BrandMark(vector = PhoneIcons.Plus, size = 24.dp, tint = palette.ground)
    }
}

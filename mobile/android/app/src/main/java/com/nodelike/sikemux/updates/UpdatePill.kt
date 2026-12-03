package com.nodelike.sikemux.updates

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun UpdatePill(
    state: UpdateState,
    onAction: () -> Unit,
    modifier: Modifier = Modifier,
    dismissedVersionCode: Int = 0,
    onDismiss: (() -> Unit)? = null,
) {
    val visible = shouldShowUpdateBanner(state, dismissedVersionCode)
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    var wasReady by remember { mutableStateOf(state is UpdateState.ReadyToInstall) }
    val isReady = state is UpdateState.ReadyToInstall
    LaunchedEffect(isReady) {
        if (isReady && !wasReady) {
            haptics.streamDone()
        }
        wasReady = isReady
    }

    AnimatedVisibility(
        visible = visible,
        enter = fadeIn(SikemuxMotion.fluid(reduced)) + expandVertically(SikemuxMotion.fluid(reduced)),
        exit = fadeOut(SikemuxMotion.snappy(reduced)) + shrinkVertically(SikemuxMotion.snappy(reduced)),
        modifier = modifier,
    ) {
        UpdatePillBody(state = state, onAction = onAction, onDismiss = onDismiss)
    }
}

internal fun shouldShowUpdateBanner(
    state: UpdateState,
    dismissedVersionCode: Int,
): Boolean =
    when (state) {
        is UpdateState.Available -> state.mandatory || state.versionCode != dismissedVersionCode
        is UpdateState.Downloading,
        is UpdateState.ReadyToInstall,
        is UpdateState.Installing,
        is UpdateState.NeedsInstallPermission,
        -> true
        is UpdateState.Error -> state.userVisibleOnHome
        UpdateState.Idle,
        is UpdateState.Checking,
        is UpdateState.UpToDate,
        -> false
    }

private fun isDismissibleUpdateState(state: UpdateState): Boolean =
    when (state) {
        is UpdateState.Available -> !state.mandatory
        is UpdateState.Error,
        is UpdateState.NeedsInstallPermission,
        -> true
        else -> false
    }

@Composable
private fun UpdatePillBody(
    state: UpdateState,
    onAction: () -> Unit,
    onDismiss: (() -> Unit)?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val interactive = state !is UpdateState.Downloading && state !is UpdateState.Installing
    val dismissAction = onDismiss.takeIf { isDismissibleUpdateState(state) }
    val scale by animateFloatAsState(
        targetValue = if (pressed && interactive && !reduced) 0.985f else 1f,
        animationSpec = SikemuxMotion.tactile(reduced),
        label = "updatePillScale",
    )

    val shape = RoundedCornerShape(SikemuxRadius.control)
    val (fillColor, borderColor) = updatePillColors(state)

    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .clip(shape)
                .background(fillColor)
                .border(1.dp, borderColor, shape)
                .clickable(
                    enabled = interactive,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = {
                        if (state is UpdateState.ReadyToInstall) {
                            haptics.askApprove()
                        } else {
                            haptics.tabSwitch()
                        }
                        onAction()
                    },
                ),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .defaultMinSize(minHeight = 36.dp)
                    .padding(
                        start = SikemuxSpace.s3,
                        end = if (dismissAction != null) SikemuxSpace.s1h else SikemuxSpace.s3,
                        top = SikemuxSpace.s1h,
                        bottom = SikemuxSpace.s1h,
                    ),
        ) {
            UpdateLeadingIndicator(state = state)
            Text(
                text = updateLabel(state),
                style = typography.chip,
                color = if (state is UpdateState.Error) palette.danger else palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (dismissAction != null) {
                DismissBannerButton(onDismiss = dismissAction)
            }
        }
        if (state is UpdateState.Downloading && state.progress > 0f) {
            UpdateProgressBar(progress = state.progress)
        }
    }
}

@Composable
private fun updatePillColors(state: UpdateState): Pair<Color, Color> {
    val palette = SikemuxTheme.palette
    val borderColor =
        when (state) {
            is UpdateState.Error -> palette.danger.copy(alpha = 0.55f)
            is UpdateState.ReadyToInstall -> palette.live.copy(alpha = 0.55f)
            is UpdateState.NeedsInstallPermission -> palette.warn.copy(alpha = 0.55f)
            else -> palette.borderSelected
        }
    val fillColor =
        when (state) {
            is UpdateState.Error,
            is UpdateState.ReadyToInstall,
            is UpdateState.NeedsInstallPermission,
            -> palette.raised
            else -> palette.accentSoft
        }
    return fillColor to borderColor
}

@Composable
private fun DismissBannerButton(onDismiss: () -> Unit) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(28.dp)
                .clip(CircleShape)
                .clickable(
                    role = Role.Button,
                    onClick = {
                        haptics.select()
                        onDismiss()
                    },
                )
                .semantics { contentDescription = "Dismiss update banner" },
    ) {
        BrandMark(vector = PhoneIcons.Close, size = 13.dp, tint = palette.tertiary)
    }
}

@Composable
internal fun UpdateProgressBar(
    progress: Float,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val animated by animateFloatAsState(
        targetValue = progress.coerceIn(0f, 1f),
        animationSpec = SikemuxMotion.snappy(SikemuxTheme.reducedMotion),
        label = "updateProgress",
    )
    Box(
        modifier =
            modifier
                .fillMaxWidth()
                .height(2.5.dp)
                .background(palette.border),
    ) {
        Box(
            modifier =
                Modifier
                    .fillMaxWidth(animated)
                    .height(2.5.dp)
                    .background(palette.accent),
        )
    }
}

@Composable
private fun UpdateLeadingIndicator(state: UpdateState) {
    val palette = SikemuxTheme.palette
    when (state) {
        is UpdateState.Downloading -> {
            if (state.progress > 0f) {
                CircularProgressIndicator(
                    progress = { state.progress },
                    color = palette.accent,
                    trackColor = palette.border,
                    strokeWidth = 2.dp,
                    modifier = Modifier.size(14.dp),
                )
            } else {
                CircularProgressIndicator(
                    color = palette.accent,
                    strokeWidth = 2.dp,
                    modifier = Modifier.size(14.dp),
                )
            }
        }
        is UpdateState.Installing -> {
            CircularProgressIndicator(
                color = palette.accent,
                strokeWidth = 2.dp,
                modifier = Modifier.size(14.dp),
            )
        }
        is UpdateState.ReadyToInstall -> StatusDot(palette.live)
        is UpdateState.NeedsInstallPermission -> StatusDot(palette.warn)
        is UpdateState.Error -> StatusDot(palette.danger)
        else -> StatusDot(palette.accent)
    }
}

@Composable
private fun StatusDot(color: Color) {
    Box(
        modifier =
            Modifier
                .size(7.dp)
                .clip(RoundedCornerShape(4.dp))
                .background(color),
    )
}

private fun updateLabel(state: UpdateState): String =
    when (state) {
        is UpdateState.Available -> "Update v${state.version} available · Tap to update"
        is UpdateState.Downloading -> {
            val pct = (state.progress * 100f).toInt().coerceIn(0, 100)
            if (pct > 0) "Downloading v${state.version} · $pct%" else "Downloading v${state.version}…"
        }
        is UpdateState.ReadyToInstall ->
            if (state.source == UpdateChannelSource.PlayStore) {
                "Update ready · Tap to restart"
            } else {
                "v${state.version} ready · Tap to install"
            }
        is UpdateState.Installing -> "Installing v${state.version}…"
        is UpdateState.NeedsInstallPermission -> "Allow installs in Settings to update"
        is UpdateState.Error -> "Update failed · Tap to retry"
        UpdateState.Idle,
        is UpdateState.Checking,
        is UpdateState.UpToDate,
        -> ""
    }

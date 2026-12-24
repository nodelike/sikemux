package com.nodelike.sikemux.voice

import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.StartOffset
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun VoiceCallOverlay(
    call: VoiceCallSession,
    onInterrupt: () -> Unit,
    onToggleMute: () -> Unit,
    onToggleCaptions: () -> Unit,
    onMinimize: () -> Unit,
    onEnd: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val wash = remember(palette.accent) { listOf(palette.accent.copy(alpha = 0.10f), Color.Transparent) }
    val minimize = {
        haptics.tabSwitch()
        onMinimize()
    }
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier =
            Modifier
                .fillMaxSize()
                .background(palette.sunken)
                .drawBehind {
                    drawRect(Brush.radialGradient(wash, Offset(center.x, size.height * 0.4f), size.width * 0.8f))
                }
                // Nothing under the sheet hears its touches.
                .clickable(interactionSource = remember { MutableInteractionSource() }, indication = null) {}
                .statusBarsPadding()
                .navigationBarsPadding()
                .padding(top = 8.dp, bottom = 24.dp),
    ) {
        TopLine(
            call = call,
            onMinimize = minimize,
            onToggleCaptions = {
                haptics.select()
                onToggleCaptions()
            },
        )
        Spacer(Modifier.weight(1f))
        CymaticsOrb(
            phase = call.phase,
            rmsLevel = call.rmsLevel,
            onTap = {
                haptics.select()
                onInterrupt()
            },
        )
        StateLine(call)
        Spacer(Modifier.weight(1f))
        Captions(call)
        Controls(
            muted = call.muted,
            onToggleMute = {
                haptics.select()
                onToggleMute()
            },
            onChat = minimize,
            onEnd = {
                haptics.askDeny()
                onEnd()
            },
        )
    }
}

@Composable
private fun TopLine(
    call: VoiceCallSession,
    onMinimize: () -> Unit,
    onToggleCaptions: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp),
    ) {
        CornerButton(PhoneIcons.Chevron, "Minimize the call", palette.secondary, onMinimize, turn = 90f)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
            modifier = Modifier.weight(1f),
        ) {
            LiveDot()
            Text(
                text = call.agentLabel,
                style = SikemuxTheme.typography.ui(15f, FontWeight.SemiBold),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            Text(
                text = formatVoiceElapsed(call.elapsedSec),
                style = SikemuxTheme.typography.mono(12f),
                color = palette.tertiary,
            )
        }
        CornerButton(
            icon = PhoneIcons.Captions,
            label = if (call.captionsVisible) "Hide captions" else "Show captions",
            tint = if (call.captionsVisible) palette.accent else palette.tertiary,
            onClick = onToggleCaptions,
        )
    }
}

@Composable
private fun CornerButton(
    icon: ImageVector,
    label: String,
    tint: Color,
    onClick: () -> Unit,
    turn: Float = 0f,
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(44.dp)
                .clip(CircleShape)
                .clickable(role = Role.Button, onClick = onClick)
                .semantics { contentDescription = label },
    ) {
        BrandMark(icon, size = 20.dp, tint = tint, modifier = Modifier.rotate(turn))
    }
}

// One word for what the call is doing, or the work the agent has gone off to do.
@Composable
private fun StateLine(call: VoiceCallSession) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier.heightIn(min = 30.dp).padding(horizontal = 30.dp),
    ) {
        val work = call.thinkingStatus
        if (work == null) {
            Text(
                text = call.statusLabel,
                style = SikemuxTheme.typography.ui(13.5f, FontWeight.Medium),
                color = palette.tertiary,
            )
            return@Box
        }
        val shape = RoundedCornerShape(999.dp)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier =
                Modifier
                    .clip(shape)
                    .background(palette.raised)
                    .border(1.dp, palette.borderStrong, shape)
                    .padding(horizontal = 12.dp, vertical = 6.dp),
        ) {
            Text(
                text = work,
                style = SikemuxTheme.typography.ui(12.5f),
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            WorkingDots()
        }
    }
}

@Composable
private fun WorkingDots() {
    val palette = SikemuxTheme.palette
    val still = SikemuxTheme.reducedMotion
    val beat = rememberInfiniteTransition(label = "working")
    Row(horizontalArrangement = Arrangement.spacedBy(3.dp)) {
        repeat(3) { dot ->
            val lit by beat.animateFloat(
                initialValue = if (still) 0.7f else 0.25f,
                targetValue = if (still) 0.7f else 1f,
                animationSpec =
                    infiniteRepeatable(tween(DOT_MS), RepeatMode.Reverse, StartOffset(dot * DOT_MS / 3)),
                label = "workingDot",
            )
            Box(
                Modifier
                    .size(4.dp)
                    .graphicsLayer { alpha = lit }
                    .clip(CircleShape)
                    .background(palette.accent),
            )
        }
    }
}

@Composable
private fun Captions(call: VoiceCallSession) {
    val palette = SikemuxTheme.palette
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.Bottom),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 74.dp)
                .padding(horizontal = 30.dp),
    ) {
        if (!call.captionsVisible) return@Column
        val now = call.captions.lastOrNull() ?: return@Column
        call.captions.getOrNull(call.captions.lastIndex - 1)?.let { before ->
            Text(
                text = before.text,
                style = SikemuxTheme.typography.ui(13.5f),
                color = palette.tertiary,
                textAlign = TextAlign.Center,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Text(
            text = now.text,
            style = SikemuxTheme.typography.ui(17f).copy(lineHeight = 24.sp),
            color = palette.ink,
            textAlign = TextAlign.Center,
            maxLines = 4,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun Controls(
    muted: Boolean,
    onToggleMute: () -> Unit,
    onChat: () -> Unit,
    onEnd: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(34.dp),
        modifier = Modifier.padding(top = 28.dp),
    ) {
        Control(
            icon = if (muted) PhoneIcons.MicOff else PhoneIcons.Mic,
            label = if (muted) "Unmute" else "Mute",
            fill = if (muted) palette.ink else palette.raised,
            tint = if (muted) palette.ground else palette.ink,
            onClick = onToggleMute,
        )
        Control(PhoneIcons.Message, "Chat", palette.raised, palette.ink, onChat)
        Control(PhoneIcons.Close, "End", palette.danger, palette.sunken, onEnd)
    }
}

@Composable
private fun Control(
    icon: ImageVector,
    label: String,
    fill: Color,
    tint: Color,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(62.dp)
                    .clip(CircleShape)
                    .background(fill)
                    .border(1.dp, if (fill == palette.raised) palette.borderStrong else Color.Transparent, CircleShape)
                    .clickable(role = Role.Button, onClick = onClick)
                    .semantics { contentDescription = label },
        ) {
            BrandMark(icon, size = 24.dp, tint = tint)
        }
        Text(
            text = label,
            style = SikemuxTheme.typography.ui(11.5f, FontWeight.Medium),
            color = palette.tertiary,
        )
    }
}

private const val DOT_MS = 600

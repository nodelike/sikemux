package com.nodelike.sikemux.voice

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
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

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier =
            Modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding()
                .navigationBarsPadding()
                .padding(horizontal = 20.dp, vertical = 14.dp),
    ) {
        CallTopBar(
            call = call,
            onToggleCaptions = {
                haptics.select()
                onToggleCaptions()
            },
            onMinimize = {
                haptics.tabSwitch()
                onMinimize()
            },
        )

        Spacer(modifier = Modifier.weight(1f))

        CymaticsOrb(
            phase = call.phase,
            rmsLevel = call.rmsLevel,
            size = 200.dp,
            onTap = {
                haptics.select()
                onInterrupt()
            },
        )

        Spacer(modifier = Modifier.height(16.dp))

        Text(
            text = call.statusLabel,
            style = SikemuxTheme.typography.ui(18f),
            color = palette.ink,
        )
        Text(
            text = call.hintLabel,
            style = SikemuxTheme.typography.ui(13f),
            color = palette.tertiary,
            modifier = Modifier.padding(top = 4.dp),
        )

        call.thinkingStatus?.let { status ->
            Spacer(modifier = Modifier.height(12.dp))
            Box(
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(palette.overlay)
                        .border(1.dp, palette.border, RoundedCornerShape(999.dp))
                        .padding(horizontal = 12.dp, vertical = 6.dp),
            ) {
                Text(
                    text = status,
                    style = SikemuxTheme.typography.mono(11.5f),
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        Spacer(modifier = Modifier.weight(1f))

        if (call.captionsVisible) {
            CaptionsCard(captions = call.captions)
            Spacer(modifier = Modifier.height(18.dp))
        }

        CallControlsRow(
            muted = call.muted,
            onToggleMute = {
                haptics.select()
                onToggleMute()
            },
            onMinimize = {
                haptics.tabSwitch()
                onMinimize()
            },
            onEnd = {
                haptics.askDeny()
                onEnd()
            },
        )
    }
}

@Composable
private fun CallTopBar(
    call: VoiceCallSession,
    onToggleCaptions: () -> Unit,
    onMinimize: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    text = call.agentLabel,
                    style = SikemuxTheme.typography.ui(16f),
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                VoiceLiveBadge()
            }
            Text(
                text = "${call.hostName} · ${formatVoiceElapsed(call.elapsedSec)}",
                style = SikemuxTheme.typography.mono(11.5f),
                color = palette.tertiary,
            )
        }

        val ccShape = RoundedCornerShape(999.dp)
        Box(
            modifier =
                Modifier
                    .clip(ccShape)
                    .background(if (call.captionsVisible) palette.accent.copy(alpha = 0.16f) else palette.overlay)
                    .border(
                        1.dp,
                        if (call.captionsVisible) palette.accent.copy(alpha = 0.45f) else palette.border,
                        ccShape,
                    )
                    .clickable(role = Role.Button, onClick = onToggleCaptions)
                    .padding(horizontal = 10.dp, vertical = 6.dp)
                    .semantics { contentDescription = "Toggle live captions" },
        ) {
            Text(
                text = "CC",
                style = SikemuxTheme.typography.mono(11.5f),
                color = if (call.captionsVisible) palette.accent else palette.secondary,
            )
        }

        Box(
            modifier =
                Modifier
                    .clip(ccShape)
                    .background(palette.overlay)
                    .border(1.dp, palette.border, ccShape)
                    .clickable(role = Role.Button, onClick = onMinimize)
                    .padding(horizontal = 10.dp, vertical = 6.dp),
        ) {
            Text(
                text = "Chat",
                style = SikemuxTheme.typography.ui(12f),
                color = palette.ink,
            )
        }
    }
}

@Composable
private fun CaptionsCard(captions: List<VoiceCaptionLine>) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.card)
    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 14.dp, vertical = 12.dp),
    ) {
        if (captions.isEmpty()) {
            Text(
                text = "Live captions appear here as you talk.",
                style = SikemuxTheme.typography.ui(13f),
                color = palette.tertiary,
            )
        } else {
            captions.takeLast(MAX_VISIBLE_CAPTIONS).forEach { line ->
                Text(
                    text = "${line.speaker}: ${line.text}",
                    style = SikemuxTheme.typography.ui(13f),
                    color = if (line.isUser) palette.secondary else palette.ink,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun CallControlsRow(
    muted: Boolean,
    onToggleMute: () -> Unit,
    onMinimize: () -> Unit,
    onEnd: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(24.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.padding(bottom = 12.dp),
    ) {
        CallActionCircle(
            icon = PhoneIcons.Mic,
            label = if (muted) "Unmute" else "Mute",
            background = if (muted) palette.warn.copy(alpha = 0.22f) else palette.overlay,
            tint = if (muted) palette.warn else palette.ink,
            onClick = onToggleMute,
        )
        CallActionCircle(
            icon = PhoneIcons.Message,
            label = "Chat",
            background = palette.overlay,
            tint = palette.ink,
            onClick = onMinimize,
        )
        CallActionCircle(
            icon = PhoneIcons.Phone,
            label = "End",
            background = palette.danger,
            tint = palette.ground,
            onClick = onEnd,
        )
    }
}

@Composable
private fun CallActionCircle(
    icon: ImageVector,
    label: String,
    background: Color,
    tint: Color,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(56.dp)
                    .clip(CircleShape)
                    .background(background)
                    .border(1.dp, palette.border, CircleShape)
                    .clickable(role = Role.Button, onClick = onClick)
                    .semantics { contentDescription = label },
        ) {
            BrandMark(icon, size = 22.dp, tint = tint)
        }
        Text(
            text = label,
            style = SikemuxTheme.typography.ui(11.5f),
            color = palette.secondary,
        )
    }
}

private const val MAX_VISIBLE_CAPTIONS = 3

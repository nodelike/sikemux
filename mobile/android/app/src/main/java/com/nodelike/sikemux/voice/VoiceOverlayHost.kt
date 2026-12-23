package com.nodelike.sikemux.voice

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

val LocalVoiceStore = compositionLocalOf<VoiceStore?> { null }

@Composable
fun VoiceDockedHost(
    voice: VoiceStore,
    content: @Composable () -> Unit,
) {
    val state by voice.state.collectAsState()
    val call = state.call
    Column(Modifier.fillMaxSize()) {
        if (call.active && call.minimized) {
            Box(Modifier.fillMaxWidth().statusBarsPadding()) {
                VoiceMinimizedBar(
                    call = call,
                    onExpand = { voice.setMinimized(false) },
                    onToggleMute = voice::toggleMute,
                    onEnd = voice::endCall,
                )
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) { content() }
    }
}

@Composable
fun VoiceOverlayHost(voice: VoiceStore) {
    val state by voice.state.collectAsState()
    val call = state.call

    if (call.active && !call.minimized) {
        BackHandler { voice.setMinimized(true) }
        VoiceCallOverlay(
            call = call,
            onInterrupt = voice::interruptCall,
            onToggleMute = voice::toggleMute,
            onToggleCaptions = voice::toggleCaptions,
            onMinimize = { voice.setMinimized(true) },
            onEnd = voice::endCall,
        )
    }

    if (state.settingsOpen) {
        VoiceSettingsSheet(
            voice = voice,
            onClose = voice::closeSettings,
        )
    }
}

@Composable
fun VoiceMinimizedBar(
    call: VoiceCallSession,
    onExpand: () -> Unit,
    onToggleMute: () -> Unit,
    onEnd: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(SikemuxRadius.card)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 6.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.accent.copy(alpha = 0.45f), shape)
                .clickable(role = Role.Button) {
                    haptics.tabSwitch()
                    onExpand()
                }
                .padding(horizontal = 12.dp, vertical = 8.dp),
    ) {
        CymaticsOrb(
            phase = call.phase,
            rmsLevel = call.rmsLevel,
            size = 28.dp,
        )
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = "${call.agentLabel} · ${call.statusLabel}",
                style = SikemuxTheme.typography.ui(13f),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = formatVoiceElapsed(call.elapsedSec),
                style = SikemuxTheme.typography.mono(11f),
                color = palette.tertiary,
            )
        }
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(32.dp)
                    .clip(CircleShape)
                    .background(if (call.muted) palette.warn.copy(alpha = 0.2f) else palette.overlay)
                    .clickable(role = Role.Button) {
                        haptics.select()
                        onToggleMute()
                    }
                    .semantics { contentDescription = if (call.muted) "Unmute" else "Mute" },
        ) {
            BrandMark(
                PhoneIcons.Mic,
                size = 15.dp,
                tint = if (call.muted) palette.warn else palette.ink,
            )
        }
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(32.dp)
                    .clip(CircleShape)
                    .background(palette.danger)
                    .clickable(role = Role.Button) {
                        haptics.askDeny()
                        onEnd()
                    }
                    .semantics { contentDescription = "End live voice call" },
        ) {
            BrandMark(PhoneIcons.Phone, size = 15.dp, tint = palette.ground)
        }
    }
}

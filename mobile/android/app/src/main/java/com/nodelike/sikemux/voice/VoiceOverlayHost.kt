package com.nodelike.sikemux.voice

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private const val SHEET_MS = 340
private val SheetEase = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)

val LocalVoiceStore = compositionLocalOf<VoiceStore?> { null }

/** Draws its content in the theme of the host named by its core. */
typealias HostTheme = @Composable (core: String?, content: @Composable () -> Unit) -> Unit

@Composable
fun VoiceDockedHost(
    voice: VoiceStore,
    hostTheme: HostTheme,
    content: @Composable () -> Unit,
) {
    val state = voice.shown()
    val call = state.call
    val docked = call.active && call.minimized
    Column(Modifier.fillMaxSize()) {
        if (docked) {
            hostTheme(call.core) {
                Box(Modifier.fillMaxWidth().background(SikemuxTheme.palette.ground).statusBarsPadding()) {
                    VoiceMinimizedBar(
                        call = call,
                        onExpand = { voice.setMinimized(false) },
                        onToggleMute = voice::toggleMute,
                        onEnd = voice::endCall,
                    )
                }
            }
        }
        // The bar has already cleared the status bar for the screen under it.
        val clearedAbove = if (docked) WindowInsets.statusBars else WindowInsets(0)
        Box(Modifier.weight(1f).fillMaxWidth().consumeWindowInsets(clearedAbove)) { content() }
    }
}

@Composable
fun VoiceOverlayHost(
    voice: VoiceStore,
    hostTheme: HostTheme,
    quickDictation: @Composable () -> Unit,
) {
    val state = voice.shown()
    val call = state.call

    val open = call.active && !call.minimized
    // What the sheet last held stays on it as it slides away.
    val lastOpen = remember { arrayOf(call) }
    if (open) lastOpen[0] = call
    BackHandler(enabled = open) { voice.setMinimized(true) }
    AnimatedVisibility(
        visible = open,
        enter = slideInVertically(tween(SHEET_MS, easing = SheetEase)) { it },
        exit = slideOutVertically(tween(SHEET_MS, easing = SheetEase)) { it },
    ) {
        hostTheme(lastOpen[0].core) {
            VoiceCallOverlay(
                call = lastOpen[0],
                onInterrupt = voice::interruptCall,
                onToggleMute = voice::toggleMute,
                onToggleCaptions = voice::toggleCaptions,
                onMinimize = { voice.setMinimized(true) },
                onEnd = voice::endCall,
            )
        }
    }

    if (state.settingsOpen) {
        VoiceSettingsSheet(
            voice = voice,
            onClose = voice::closeSettings,
            quickDictation = quickDictation,
        )
    }
}

/** A call put aside: one line that opens it again. */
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
    val shape = RoundedCornerShape(12.dp)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier =
            modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 8.dp)
                .height(44.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.borderStrong, shape)
                .clickable(role = Role.Button, onClickLabel = "Open the call") {
                    haptics.tabSwitch()
                    onExpand()
                }
                .padding(start = 14.dp, end = 6.dp),
    ) {
        LiveDot()
        VoiceGlyph(
            ink = if (call.muted) palette.tertiary else palette.accent,
            height = 18.dp,
            swinging = !call.muted,
        )
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.weight(1f),
        ) {
            Text(
                text = call.agentLabel,
                style = SikemuxTheme.typography.ui(13.5f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            Text(
                text = call.statusLabel,
                style = SikemuxTheme.typography.ui(12.5f),
                color = palette.tertiary,
                maxLines = 1,
            )
        }
        Text(
            text = formatVoiceElapsed(call.elapsedSec),
            style = SikemuxTheme.typography.mono(11.5f),
            color = palette.tertiary,
        )
        BarButton(
            icon = if (call.muted) PhoneIcons.MicOff else PhoneIcons.Mic,
            label = if (call.muted) "Unmute" else "Mute",
            tint = if (call.muted) palette.ink else palette.secondary,
            fill = Color.Transparent,
            onClick = {
                haptics.select()
                onToggleMute()
            },
        )
        BarButton(
            icon = PhoneIcons.Close,
            label = "End call",
            tint = palette.sunken,
            fill = palette.danger,
            onClick = {
                haptics.askDeny()
                onEnd()
            },
        )
    }
}

@Composable
private fun BarButton(
    icon: ImageVector,
    label: String,
    tint: Color,
    fill: Color,
    onClick: () -> Unit,
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(32.dp)
                .clip(CircleShape)
                .background(fill)
                .clickable(role = Role.Button, onClick = onClick)
                .semantics { contentDescription = label },
    ) {
        BrandMark(icon, size = 16.dp, tint = tint)
    }
}

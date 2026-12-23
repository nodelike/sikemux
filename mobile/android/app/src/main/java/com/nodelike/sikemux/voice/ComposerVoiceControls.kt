package com.nodelike.sikemux.voice

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun ComposerVoiceBanner(
    voice: VoiceStore,
    modifier: Modifier = Modifier,
) {
    val state by voice.state.collectAsState()
    val notice = state.notice ?: return
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    val accent = if (notice.isWarning) palette.warn else palette.accent
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            modifier
                .fillMaxWidth()
                .padding(bottom = SikemuxSpace.s2)
                .clip(shape)
                .background(accent.copy(alpha = 0.12f))
                .border(1.dp, accent.copy(alpha = 0.30f), shape)
                .padding(horizontal = 12.dp, vertical = 8.dp),
    ) {
        Text(
            text = notice.message,
            style = SikemuxTheme.typography.ui(12.5f),
            color = palette.ink,
            modifier = Modifier.weight(1f),
        )
        Text(
            text = "Dismiss",
            style = SikemuxTheme.typography.ui(12f),
            color = palette.secondary,
            modifier =
                Modifier
                    .clip(RoundedCornerShape(6.dp))
                    .clickable(role = Role.Button, onClick = voice::clearNotice)
                    .padding(horizontal = 6.dp, vertical = 2.dp),
        )
    }
}

@Composable
fun ComposerDictationPanel(
    voice: VoiceStore,
    modifier: Modifier = Modifier,
) {
    val state by voice.state.collectAsState()
    val dictation = state.dictation
    if (!dictation.active) return

    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val cleaning = dictation.phase == DictationPhase.CLEANING
    val shape = RoundedCornerShape(SikemuxRadius.control)

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            modifier
                .fillMaxWidth()
                .padding(bottom = SikemuxSpace.s2)
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.accent.copy(alpha = 0.45f), shape)
                .padding(horizontal = 12.dp, vertical = 10.dp),
    ) {
        if (cleaning) {
            CircularProgressIndicator(
                color = palette.accent,
                strokeWidth = 2.dp,
                modifier = Modifier.size(16.dp),
            )
            Text(
                text = "Cleaning up...",
                style = SikemuxTheme.typography.ui(13f),
                color = palette.secondary,
                modifier = Modifier.weight(1f),
            )
        } else {
            Box(
                modifier =
                    Modifier
                        .size(8.dp)
                        .clip(CircleShape)
                        .background(palette.danger),
            )
            Text(
                text = formatVoiceElapsed(dictation.elapsedSec),
                style = SikemuxTheme.typography.mono(12f),
                color = palette.ink,
            )
            VoiceWaveformBars(
                levels = dictation.levels,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = "Cancel",
                style = SikemuxTheme.typography.ui(12f),
                color = palette.secondary,
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .clickable(role = Role.Button) {
                            haptics.askDeny()
                            voice.cancelDictation()
                        }
                        .padding(horizontal = 6.dp, vertical = 4.dp),
            )
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(30.dp)
                        .clip(CircleShape)
                        .background(palette.raised)
                        .clickable(role = Role.Button) {
                            haptics.select()
                            voice.stopDictation(sendImmediately = false)
                        }
                        .semantics { contentDescription = "Insert transcript into draft" },
            ) {
                BrandMark(PhoneIcons.Check, size = 14.dp, tint = palette.ink)
            }
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(30.dp)
                        .clip(CircleShape)
                        .background(palette.accent)
                        .clickable(role = Role.Button) {
                            haptics.askApprove()
                            voice.stopDictation(sendImmediately = true)
                        }
                        .semantics { contentDescription = "Send dictated message" },
            ) {
                BrandMark(PhoneIcons.ArrowUp, size = 14.dp, tint = palette.ground)
            }
        }
    }
}

@Composable
fun ComposerVoiceActions(
    voice: VoiceStore,
    core: String,
    agentId: String,
    agentLabel: String,
    hostName: String,
    showLiveCall: Boolean,
    enabled: Boolean,
    onDictationFinished: (text: String, sendImmediately: Boolean) -> Unit,
) {
    val context = LocalContext.current
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val state by voice.state.collectAsState()
    var pendingAction by remember { mutableStateOf<(() -> Unit)?>(null) }

    val micLauncher =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            val action = pendingAction
            pendingAction = null
            if (granted) {
                action?.invoke()
            } else {
                voice.clearNotice()
            }
        }

    fun withMicPermission(action: () -> Unit) {
        val granted =
            ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
        if (granted) {
            action()
        } else {
            pendingAction = action
            micLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    IconActionButton(
        onClick = {
            haptics.select()
            if (state.dictation.active) {
                voice.stopDictation(sendImmediately = false)
            } else {
                withMicPermission {
                    voice.startDictation(core = core, agentId = agentId, onFinished = onDictationFinished)
                }
            }
        },
        contentDescription = if (state.dictation.active) "Stop dictation" else "Dictate message",
        enabled = enabled,
        tint = if (state.dictation.active) palette.accent else palette.inkDim,
        modifier = Modifier.size(width = 32.dp, height = 34.dp),
    ) {
        BrandMark(PhoneIcons.Mic, size = 17.dp)
    }

    if (showLiveCall) {
        val liveHere = state.call.active && state.call.core == core && state.call.agentId == agentId
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(32.dp)
                    .clip(CircleShape)
                    .background(if (liveHere) palette.accent else palette.raised)
                    .border(
                        width = 1.dp,
                        color = if (liveHere) palette.accent else palette.border,
                        shape = CircleShape,
                    )
                    .clickable(enabled = enabled, role = Role.Button) {
                        haptics.askApprove()
                        withMicPermission {
                            voice.startCall(
                                core = core,
                                agentId = agentId,
                                agentLabel = agentLabel,
                                hostName = hostName,
                            )
                        }
                    }
                    .semantics { contentDescription = "Start live voice call" },
        ) {
            BrandMark(
                PhoneIcons.Phone,
                size = 15.dp,
                tint = if (liveHere) palette.ground else palette.ink,
            )
        }
    }
}

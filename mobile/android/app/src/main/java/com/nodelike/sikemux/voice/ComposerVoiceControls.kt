package com.nodelike.sikemux.voice

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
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
fun ComposerVoiceBanner(modifier: Modifier = Modifier) {
    val voice = LocalVoiceStore.current ?: return
    val notice = voice.shown().notice ?: return
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            modifier
                .fillMaxWidth()
                .padding(bottom = SikemuxSpace.s2)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, if (notice.isWarning) palette.warn.copy(alpha = 0.3f) else palette.borderStrong, shape)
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
fun ComposerVoiceActions(
    voice: VoiceStore,
    core: String,
    agentId: String,
    agentLabel: String,
    hostName: String,
    enabled: Boolean,
    onDictationFinished: (text: String, sendImmediately: Boolean) -> Unit,
    primary: @Composable (onTalk: (() -> Unit)?) -> Unit,
) {
    val context = LocalContext.current
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val state = voice.shown()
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

    primary {
        haptics.askApprove()
        withMicPermission {
            voice.startCall(core = core, agentId = agentId, agentLabel = agentLabel, hostName = hostName)
        }
    }
}

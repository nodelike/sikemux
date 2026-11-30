package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.LauncherInfo
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
internal fun NewChatBox(
    state: NewChatState,
    launcher: LauncherInfo?,
    sendable: Boolean,
    parts: NewChatParts,
    onAttach: () -> Unit,
    onStash: () -> Unit,
    onModel: () -> Unit,
    onStart: () -> Unit,
    onHoldStart: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(SikemuxRadius.control)
    val edge =
        when {
            state.mode(launcher) == PermissionMode.BYPASS -> palette.accent.copy(alpha = YOLO_EDGE_ALPHA)
            state.focused -> palette.borderSelected
            else -> palette.border
        }
    Column(
        Modifier
            .padding(start = 10.dp, end = 10.dp, top = SikemuxSpace.s2)
            .fillMaxWidth()
            .clip(shape)
            .background(palette.composer)
            .border(1.dp, edge, shape)
            .padding(SikemuxSpace.s2),
    ) {
        if (state.attachments.isNotEmpty() || state.chips.isNotEmpty()) parts.attachments(state)
        parts.input(state, NEW_CHAT_PLACEHOLDER, !state.starting)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s0),
            modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
        ) {
            val canAdd = !state.starting && state.room > 0
            IconActionButton(
                onClick = {
                    haptics.select()
                    onAttach()
                },
                contentDescription = "Add photos or files",
                enabled = canAdd,
                tint = palette.inkDim,
                modifier = Modifier.size(width = 32.dp, height = 34.dp).alpha(if (canAdd) 1f else 0.4f),
            ) { BrandMark(PhoneIcons.Plus, size = 17.dp) }
            IconActionButton(
                onClick = {
                    haptics.select()
                    onStash()
                },
                contentDescription = "Stash",
                tint = palette.inkDim,
                modifier = Modifier.size(width = 32.dp, height = 34.dp),
            ) { BrandMark(PhoneIcons.Stash, size = 17.dp) }
            if (launcher != null) {
                parts.yolo(
                    state.mode(launcher) ?: launcher.permissionMode,
                    launcher.provider,
                    state.starting || state.started != null,
                ) {
                    state.chosenMode = it
                }
                Box(
                    contentAlignment = Alignment.CenterStart,
                    modifier = Modifier.weight(1f),
                ) {
                    parts.modelChip(
                        launcher.provider,
                        state.routed?.model ?: label(state.picked(launcher.model)),
                        label(state.picked(launcher.effort)),
                        state.started == null,
                        {
                            haptics.select()
                            onModel()
                        },
                    )
                }
            } else {
                Spacer(Modifier.weight(1f))
            }
            NewChatStartButton(sendable, state.starting, state.stashable, onStart, onHoldStart)
        }
    }
}

private fun label(picker: ConfigPicker?): String? =
    picker?.let { p ->
        p.choices.firstOrNull {
            it.value == p.current
        }?.label
    }

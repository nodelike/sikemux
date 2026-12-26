package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.LauncherInfo
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.DictationTarget

@Composable
internal fun NewChatBox(
    state: NewChatState,
    launcher: LauncherInfo?,
    agent: CatalogAgent?,
    project: ProjectInfo?,
    hostFiles: HostFiles?,
    sendable: Boolean,
    onAttach: () -> Unit,
    onModel: () -> Unit,
    onStart: () -> Unit,
    onHoldStart: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val focus = remember(state) { ComposerFocus() }
    val target = DictationTarget.newChat(state.core, project?.id)
    ComposerBox(
        draft = state.draft,
        focus = focus,
        target = target,
        placeholder = NEW_CHAT_PLACEHOLDER,
        onPaste = { state.attach(it, focus.caret) },
        onSend = onStart,
        onDictated = rememberDictated(target, state.draft, onStart, onKept = state::keep),
        onAdd = onAttach,
        onRemoveAttachment = state::removeAttachment,
        hostFiles = hostFiles,
        editable = !state.starting,
        onFocus = { state.focused = it },
        edge = yoloEdge(state.mode(launcher)),
        promises = true,
        middle = {
            if (launcher == null) {
                Spacer(Modifier.weight(1f))
                return@ComposerBox
            }
            PermissionChip(
                mode = state.mode(launcher) ?: launcher.permissionMode,
                agent = agent,
                locked = state.starting || state.started != null,
                onPick = { state.chosenMode = it },
            )
            Box(contentAlignment = Alignment.CenterStart, modifier = Modifier.weight(1f)) {
                ModelChip(
                    provider = launcher.provider,
                    agentLabel = agent?.label ?: launcher.provider,
                    model = state.routed?.model ?: label(state.picked(launcher.model)),
                    effort = label(state.picked(launcher.effort)),
                    onClick = {
                        if (state.started == null) {
                            haptics.select()
                            onModel()
                        }
                    },
                )
            }
        },
        primary = { NewChatStartButton(sendable, state.starting, state.stashable, onStart, onHoldStart) },
        modifier = Modifier.padding(start = 10.dp, end = 10.dp, top = SikemuxSpace.s2),
    )
}

private fun label(picker: ConfigPicker?): String? =
    picker?.let { p ->
        p.choices.firstOrNull {
            it.value == p.current
        }?.label
    }

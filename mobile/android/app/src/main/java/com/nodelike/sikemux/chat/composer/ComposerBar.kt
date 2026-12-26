package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.RowScope
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.FailureKind
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.LocalVoiceStore
import com.nodelike.sikemux.voice.isIn
import com.nodelike.sikemux.voice.rememberMicPermission
import com.nodelike.sikemux.voice.shown

// What the chat's own row holds between attach and the mic: what the agent may do, and its model.
@Composable
internal fun RowScope.ChatPickers(
    session: ComposerSession,
    chat: ComposerChat,
    onConfigure: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val head = session.head
    val model =
        label(session.picked(head?.model))
            ?: head?.modelsUnread?.let { if (it.kind == FailureKind.SIGN_IN) "Signed out" else "No models" }
    PermissionChip(
        mode = session.permissionMode,
        agent = chat.catalog.firstOrNull { it.type == chat.provider },
        locked = head?.changingMode == true,
        onPick = session::setPermissionMode,
        work = head?.sessionMode,
        onWork = { picker, value -> session.setConfig(picker.id, value) },
    )
    Box(
        contentAlignment = Alignment.CenterStart,
        modifier = Modifier.weight(1f),
    ) {
        ModelChip(
            provider = chat.provider,
            agentLabel = AgentLooks.label(chat.catalog, chat.provider),
            model = model,
            effort = label(session.picked(head?.effort)),
            onClick = {
                haptics.select()
                onConfigure()
            },
        )
    }
}

// Stop while the turn runs, the arrow once there is something to send, and a live call while there is not.
@Composable
internal fun ChatPrimary(
    session: ComposerSession,
    chat: ComposerChat,
    sendable: Boolean,
    onSend: () -> Unit,
    onStashPrompt: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val voice = LocalVoiceStore.current
    val withMic = rememberMicPermission()
    val uploading = session.draft.uploading
    if (session.showsStop(sendable)) {
        StopButton(
            onClick = {
                haptics.askDeny()
                session.cancel()
            },
            enabled = !session.stoppingTurn,
        )
        return
    }
    val talks = voice != null && !sendable && !uploading
    SendCircle(
        busy = uploading,
        dim = !sendable && !(talks && !chat.offline),
        onClick = {
            if (talks) {
                haptics.askApprove()
                val label = AgentLooks.label(chat.catalog, chat.provider)
                withMic { voice?.startCall(session.core, session.agentId, label, chat.hostName) }
            } else {
                onSend()
            }
        },
        talks = talks,
        onCall = voice?.shown()?.call?.isIn(session.core, session.agentId) == true,
        onLongClick = if (sendable && !uploading) onStashPrompt else null,
    )
}

private fun label(picker: ConfigPicker?): String? {
    if (picker == null) return null
    return picker.choices.firstOrNull { it.value == picker.current }?.label ?: picker.current.ifEmpty { null }
}

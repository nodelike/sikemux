package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.FailureKind
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.ComposerVoiceActions
import com.nodelike.sikemux.voice.LocalVoiceStore

@Composable
internal fun ComposerBar(
    session: ComposerSession,
    chat: ComposerChat,
    sendable: Boolean,
    onAdd: () -> Unit,
    onConfigure: () -> Unit,
    onSend: () -> Unit,
    onStashPrompt: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val head = session.head
    val uploading = session.draft.uploading
    val canAdd = !uploading
    val model =
        label(session.picked(head?.model))
            ?: head?.modelsUnread?.let { if (it.kind == FailureKind.SIGN_IN) "Signed out" else "No models" }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
    ) {
        IconActionButton(
            onClick = {
                haptics.select()
                onAdd()
            },
            contentDescription = "Add photos, files or stash",
            enabled = canAdd,
            tint = palette.inkDim,
            modifier = Modifier.size(width = 32.dp, height = 34.dp).alpha(if (canAdd) 1f else DISABLED_ALPHA),
        ) { BrandMark(PhoneIcons.Plus, size = 17.dp) }
        YoloToggle(
            mode = session.permissionMode,
            canSwitch = chat.catalog.firstOrNull { it.type == chat.provider }?.bypass ?: true,
            locked = head?.changingMode == true,
            onToggle = session::setPermissionMode,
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
        ComposerTrailingActions(
            session = session,
            chat = chat,
            sendable = sendable,
            uploading = uploading,
            onSend = onSend,
            onStashPrompt = onStashPrompt,
        )
    }
}

@Composable
private fun ComposerTrailingActions(
    session: ComposerSession,
    chat: ComposerChat,
    sendable: Boolean,
    uploading: Boolean,
    onSend: () -> Unit,
    onStashPrompt: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val voice = LocalVoiceStore.current
    val showStop = session.showsStop(sendable)
    if (voice != null && !chat.watchOnly) {
        ComposerVoiceActions(
            voice = voice,
            core = session.core,
            agentId = session.agentId,
            agentLabel = AgentLooks.label(chat.catalog, chat.provider),
            hostName = chat.hostName,
            showLiveCall = !showStop && !sendable && !uploading,
            enabled = !uploading && !chat.offline,
            onDictationFinished = { text, sendNow ->
                session.draft.write(appendDictatedText(session.draft.text, text))
                if (sendNow) onSend()
            },
        )
    }
    if (showStop) {
        StopButton(
            onClick = {
                haptics.askDeny()
                session.cancel()
            },
            enabled = !session.stoppingTurn,
        )
    } else if (sendable || uploading || voice == null) {
        SendCircle(
            busy = uploading,
            dim = !sendable,
            onClick = onSend,
            onLongClick = if (sendable && !uploading) onStashPrompt else null,
        )
    }
}

private fun appendDictatedText(
    existing: String,
    text: String,
): String =
    when {
        existing.isBlank() -> text
        existing.endsWith(" ") || existing.endsWith("\n") -> existing + text
        else -> "$existing $text"
    }

private const val DISABLED_ALPHA = 0.4f

private fun label(picker: ConfigPicker?): String? {
    if (picker == null) return null
    return picker.choices.firstOrNull { it.value == picker.current }?.label ?: picker.current.ifEmpty { null }
}

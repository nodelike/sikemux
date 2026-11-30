package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.FailureKind
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

// The row under the box: attach, stash, YOLO, model and effort, context, and send or stop.
@Composable
internal fun ComposerBar(
    session: ComposerSession,
    chat: ComposerChat,
    sendable: Boolean,
    onAdd: () -> Unit,
    onPickFromStash: (() -> Unit)?,
    onConfigure: () -> Unit,
    onSend: () -> Unit,
    onStashPrompt: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val head = session.head
    val uploading = session.draft.uploading
    val canAdd = !uploading && session.draft.attachments.size < LIMITS.MAX_ATTACHMENTS.toInt()
    val model =
        label(session.picked(head?.model))
            ?: head?.modelsUnread?.let { if (it.kind == FailureKind.SIGN_IN) "Signed out" else "No models" }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
    ) {
        IconActionButton(
            onClick = onAdd,
            contentDescription = "Add photos or files",
            enabled = canAdd,
            tint = palette.inkDim,
            modifier = Modifier.size(width = 32.dp, height = 34.dp).alpha(if (canAdd) 1f else DISABLED_ALPHA),
        ) { BrandMark(PhoneIcons.Plus, size = 17.dp) }
        if (onPickFromStash != null) StashButton(fresh = chat.freshInStash, onClick = onPickFromStash)
        YoloToggle(
            mode = session.permissionMode,
            canSwitch = chat.catalog.firstOrNull { it.type == chat.provider }?.bypass ?: true,
            locked = head?.changingMode == true,
            onToggle = session::setPermissionMode,
            work = head?.sessionMode,
            onWork = { picker, value -> session.setConfig(picker.id, value) },
        )
        Box(Modifier.widthIn(max = 260.dp).weight(1f, fill = false)) {
            ModelChip(
                provider = chat.provider,
                agentLabel = AgentLooks.label(chat.catalog, chat.provider),
                model = model,
                effort = label(session.picked(head?.effort)),
                onClick = onConfigure,
            )
        }
        head?.usage?.let { usage ->
            ContextRing(
                usage = usage,
                brand = AgentLooks.ringBrand(chat.catalog, chat.provider),
                onClick = onConfigure,
                summarising = session.expiredCache?.takeIf { it.summarise }?.tokens,
            )
        }
        Spacer(Modifier.weight(1f).widthIn(min = 4.dp))
        if (sendable || head?.running != true) {
            SendCircle(
                busy = uploading,
                dim = !sendable,
                onClick = onSend,
                onLongClick = if (sendable && !uploading) onStashPrompt else null,
            )
        } else {
            StopButton(onClick = session::cancel, enabled = !session.stoppingTurn)
        }
    }
}

private const val DISABLED_ALPHA = 0.4f

// The name of the value a picker holds, or the value itself when its choices do not list it.
private fun label(picker: ConfigPicker?): String? {
    if (picker == null) return null
    return picker.choices.firstOrNull { it.value == picker.current }?.label ?: picker.current.ifEmpty { null }
}

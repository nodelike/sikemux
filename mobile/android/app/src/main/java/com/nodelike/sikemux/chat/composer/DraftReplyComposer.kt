package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.design.SikemuxSpace

@Composable
fun DraftReplyComposer(
    draft: ComposerDraft,
    focus: ComposerFocus,
    hint: String,
    canSend: Boolean,
    onSend: () -> Unit,
    modifier: Modifier = Modifier,
    onProblem: (String) -> Unit = {},
    problem: String? = null,
    busy: Boolean = false,
    enabled: Boolean = true,
    allowSendTapWhenDim: Boolean = false,
    floating: Boolean = false,
    core: String? = null,
    hostFiles: HostFiles? = null,
    topStrip: (@Composable () -> Unit)? = null,
    footerNote: String? = null,
) {
    var focused by remember { mutableStateOf(false) }
    var attaching by remember { mutableStateOf(false) }
    val room = (LIMITS.MAX_ATTACHMENTS.toInt() - draft.attachments.size).coerceAtLeast(0)
    val editable = enabled && !busy
    val tapSend: () -> Unit = {
        if (editable && (canSend || allowSendTapWhenDim)) onSend()
    }
    val attachPicked: (List<Attachment>) -> Unit = { picked ->
        draft.attach(picked, focus.caret)?.let(onProblem)
    }

    Column(
        modifier = modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
    ) {
        if (!problem.isNullOrBlank()) {
            ReplyProblemNotice(problem = problem, floating = floating)
        }
        ComposerCard(
            focused = focused,
            floating = floating,
            modifier = Modifier.onFocusChanged { focused = it.hasFocus },
        ) {
            topStrip?.invoke()
            if (draft.attachments.isNotEmpty() || draft.chips.isNotEmpty()) {
                ComposerAttachments(
                    attachments = draft.attachments,
                    onRemove = { id -> draft.removeAttachment(id) },
                    onRetry = tapSend,
                    chips = draft.chips,
                    onRemoveChip = draft::removeChip,
                    core = core,
                    hostFiles = hostFiles,
                )
            }
            ComposerInput(
                draft = draft,
                focus = focus,
                onPaste = attachPicked,
                placeholder = hint,
                editable = editable,
            )
            ReplyActionBar(
                secret = false,
                secretFooter = footerNote,
                canAdd = editable && room > 0,
                busy = busy,
                sendDim = !enabled || (!canSend && !busy),
                onOpenAttach = { attaching = true },
                onSend = tapSend,
            )
        }
    }

    AttachSheet(
        shown = attaching,
        room = room,
        onDismissRequest = { attaching = false },
        onAttach = attachPicked,
        onProblem = onProblem,
    )
}

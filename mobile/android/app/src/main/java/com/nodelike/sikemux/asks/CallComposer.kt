package com.nodelike.sikemux.asks

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import com.nodelike.sikemux.chat.composer.Attachment
import com.nodelike.sikemux.chat.composer.ReplyComposer

@Composable
fun CallComposer(
    text: String,
    hint: String,
    secret: Boolean,
    canSend: Boolean,
    onText: (String) -> Unit,
    onSend: () -> Unit,
    modifier: Modifier = Modifier,
    attachments: List<Attachment> = emptyList(),
    onAttach: (List<Attachment>) -> Unit = {},
    onRemoveAttachment: (String) -> Unit = {},
    onProblem: (String) -> Unit = {},
    problem: String? = null,
    busy: Boolean = false,
    enabled: Boolean = true,
    allowSendTapWhenDim: Boolean = false,
    floating: Boolean = false,
) {
    ReplyComposer(
        text = text,
        hint = hint,
        canSend = canSend,
        onText = onText,
        onSend = onSend,
        modifier = modifier,
        attachments = attachments,
        onAttach = onAttach,
        onRemoveAttachment = onRemoveAttachment,
        onProblem = onProblem,
        problem = problem,
        secret = secret,
        secretFooter = if (secret && text.isNotEmpty()) CallWords.hidden(text) else null,
        busy = busy,
        enabled = enabled,
        allowSendTapWhenDim = allowSendTapWhenDim,
        floating = floating,
    )
}

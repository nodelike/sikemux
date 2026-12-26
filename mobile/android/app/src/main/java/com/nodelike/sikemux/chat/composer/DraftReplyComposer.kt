package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.voice.DictationTarget

// `onEngagedChange` says whether the person is writing here: it has the keyboard, or already holds something.
@Composable
fun DraftReplyComposer(
    draft: ComposerDraft,
    focus: ComposerFocus,
    target: DictationTarget,
    hint: String,
    canSend: Boolean,
    onSend: () -> Unit,
    modifier: Modifier = Modifier,
    onProblem: (String) -> Unit = {},
    problem: String? = null,
    busy: Boolean = false,
    enabled: Boolean = true,
    allowSendTapWhenDim: Boolean = false,
    hostFiles: HostFiles? = null,
    topStrip: (@Composable () -> Unit)? = null,
    footerNote: String? = null,
    onEngagedChange: (Boolean) -> Unit = {},
    onDictationKept: () -> Unit = {},
) {
    var focused by remember(draft) { mutableStateOf(false) }
    var attaching by remember { mutableStateOf(false) }
    val room = (LIMITS.MAX_ATTACHMENTS.toInt() - draft.attachments.size).coerceAtLeast(0)
    val editable = enabled && !busy
    val holds = draft.text.isNotEmpty() || draft.attachments.isNotEmpty() || draft.chips.isNotEmpty()
    val engaged = focused || holds
    val tapSend: () -> Unit = {
        if (editable && (canSend || allowSendTapWhenDim)) onSend()
    }
    val dictated = rememberDictated(target, draft, tapSend, onDictationKept)
    val attachPicked: (List<Attachment>) -> Unit = { picked ->
        draft.attach(picked, focus.caret)?.let(onProblem)
    }

    ReleaseFocusWithKeyboard(focused && !holds, focus)
    LaunchedEffect(draft, engaged) { onEngagedChange(engaged) }

    Column(
        modifier = modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
    ) {
        if (!problem.isNullOrBlank()) {
            Text(
                text = problem,
                style = SikemuxTheme.typography.meta,
                color = SikemuxTheme.palette.danger,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s1),
            )
        }
        ComposerBox(
            draft = draft,
            focus = focus,
            target = target,
            placeholder = hint,
            onPaste = attachPicked,
            onSend = tapSend,
            onDictated = dictated,
            onAdd = { attaching = true },
            hostFiles = hostFiles,
            editable = editable,
            canAdd = editable && room > 0,
            onFocus = { focused = it },
            topStrip = topStrip,
            middle = { ReplyNote(footerNote) },
            primary = {
                SendCircle(busy = busy, dim = !enabled || (!canSend && !busy), onClick = tapSend)
            },
        )
    }

    AttachSheet(
        shown = attaching,
        room = room,
        onDismissRequest = { attaching = false },
        onAttach = attachPicked,
        onProblem = onProblem,
    )
}

@Composable
private fun RowScope.ReplyNote(note: String?) {
    Text(
        text = note.orEmpty(),
        style = SikemuxTheme.typography.meta,
        color = SikemuxTheme.palette.tertiary,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.weight(1f).padding(start = SikemuxSpace.s2),
    )
}

// Android leaves the caret in a field whose keyboard was put away; an empty one gives it up.
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ReleaseFocusWithKeyboard(
    idle: Boolean,
    focus: ComposerFocus,
) {
    var sawIme by remember(focus) { mutableStateOf(false) }
    val imeVisible = WindowInsets.isImeVisible
    LaunchedEffect(imeVisible) {
        if (!imeVisible && sawIme && idle) focus.clear()
        sawIme = imeVisible
    }
}

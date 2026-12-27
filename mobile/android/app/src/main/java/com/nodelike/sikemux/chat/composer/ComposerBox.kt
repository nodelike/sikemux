package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.ComposerDictation
import com.nodelike.sikemux.voice.ComposerVoiceBanner
import com.nodelike.sikemux.voice.DictateButton
import com.nodelike.sikemux.voice.DictationPromise
import com.nodelike.sikemux.voice.DictationTarget
import com.nodelike.sikemux.voice.LocalVoiceStore
import com.nodelike.sikemux.voice.dictationIn
import com.nodelike.sikemux.voice.joinDictated

// The one box every composer writes in: what is attached, the words, and a row of attach, `middle`, mic and `primary`.
// Speaking takes the words' place, and what was said lands in `draft`. Without `onSend` the words are only kept.
@Composable
internal fun ComposerBox(
    draft: ComposerDraft,
    focus: ComposerFocus,
    target: DictationTarget,
    placeholder: String,
    onPaste: (List<Attachment>) -> Unit,
    onSend: (() -> Unit)?,
    modifier: Modifier = Modifier,
    cardModifier: Modifier = Modifier,
    onDictated: (text: String, sendNow: Boolean) -> Unit = rememberDictated(target, draft, onSend),
    onAdd: (() -> Unit)? = null,
    onRemoveAttachment: (String) -> Unit = { draft.removeAttachment(it) },
    hostFiles: HostFiles? = null,
    editable: Boolean = true,
    canAdd: Boolean = editable,
    canDictate: Boolean = editable,
    onFocus: (Boolean) -> Unit = {},
    edge: Color? = null,
    promises: Boolean = false,
    above: @Composable () -> Unit = {},
    topStrip: (@Composable () -> Unit)? = null,
    middle: (@Composable RowScope.() -> Unit)? = null,
    primary: (@Composable () -> Unit)? = null,
) {
    var focused by remember(draft) { mutableStateOf(false) }
    val dictation = dictationIn(target)
    Column(modifier.fillMaxWidth()) {
        ComposerVoiceBanner(target)
        above()
        if (dictation != null && promises) DictationPromise(dictation)
        ComposerCard(
            focused = focused,
            borderColor = if (dictation != null) SikemuxTheme.palette.borderStrong else edge,
            modifier =
                cardModifier.onFocusChanged {
                    focused = it.hasFocus
                    onFocus(it.hasFocus)
                },
        ) {
            topStrip?.invoke()
            if (draft.attachments.isNotEmpty() || draft.chips.isNotEmpty()) {
                ComposerAttachments(
                    attachments = draft.attachments,
                    onRemove = onRemoveAttachment,
                    onRetry = { onSend?.invoke() },
                    chips = draft.chips,
                    onRemoveChip = draft::removeChip,
                    core = target.core,
                    hostFiles = hostFiles,
                )
            }
            if (dictation != null) {
                ComposerDictation(dictation, kept = draft.text, canSend = onSend != null)
                return@ComposerCard
            }
            ComposerInput(
                draft = draft,
                focus = focus,
                onPaste = onPaste,
                placeholder = placeholder,
                editable = editable,
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1, Alignment.End),
                modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
            ) {
                if (onAdd != null) AddButton(canAdd, onAdd)
                middle?.invoke(this)
                DictateButton(target = target, enabled = canDictate, onFinished = onDictated)
                primary?.invoke()
            }
        }
    }
}

@Composable
internal fun AddButton(
    enabled: Boolean,
    onAdd: () -> Unit,
) {
    val haptics = LocalHaptics.current
    IconActionButton(
        onClick = {
            haptics.select()
            onAdd()
        },
        contentDescription = "Add photos, files or stash",
        enabled = enabled,
        tint = SikemuxTheme.palette.inkDim,
        modifier = Modifier.size(width = 32.dp, height = 34.dp).alpha(if (enabled) 1f else 0.4f),
    ) { BrandMark(PhoneIcons.Plus, size = 17.dp) }
}

// Puts dictated words after the ones already in `draft`, then sends if asked. Leaving the screen keeps what was said.
@Composable
internal fun rememberDictated(
    target: DictationTarget,
    draft: ComposerDraft,
    onSend: (() -> Unit)?,
    onKept: () -> Unit = {},
): (text: String, sendNow: Boolean) -> Unit {
    val voice = LocalVoiceStore.current
    val send by rememberUpdatedState(onSend)
    val kept by rememberUpdatedState(onKept)
    var sendsAsked by remember(draft) { mutableIntStateOf(0) }
    LaunchedEffect(sendsAsked) {
        if (sendsAsked == 0) return@LaunchedEffect
        // `onSend` can only send the new words once the screen has drawn with them.
        withFrameNanos {}
        send?.invoke()
    }
    DisposableEffect(voice, target.core, target.composer) {
        onDispose {
            val heard = voice?.state?.value?.dictation ?: return@onDispose
            if (heard.active && heard.target?.sameComposer(target) == true) voice.stopDictation(sendImmediately = false)
        }
    }
    return remember(draft) {
        { text, sendNow ->
            draft.write(joinDictated(draft.text, text))
            kept()
            if (sendNow) sendsAsked += 1
        }
    }
}

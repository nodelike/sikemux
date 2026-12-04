package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@OptIn(ExperimentalLayoutApi::class)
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
    compactWhenIdle: Boolean = false,
    compactChip: (@Composable () -> Unit)? = null,
    onExpandedChange: (Boolean) -> Unit = {},
) {
    var focused by remember(draft) { mutableStateOf(false) }
    var expandedOnTap by remember(draft) { mutableStateOf(false) }
    var attaching by remember { mutableStateOf(false) }
    val room = (LIMITS.MAX_ATTACHMENTS.toInt() - draft.attachments.size).coerceAtLeast(0)
    val editable = enabled && !busy
    val expanded =
        shouldExpandComposer(compactWhenIdle, focused, expandedOnTap, draft, problem, busy)
    val tapSend: () -> Unit = {
        if (editable && (canSend || allowSendTapWhenDim)) onSend()
    }
    val attachPicked: (List<Attachment>) -> Unit = { picked ->
        draft.attach(picked, focus.caret)?.let(onProblem)
    }

    CollapseOnImeDismissEffect(
        draft = draft,
        compactWhenIdle = compactWhenIdle,
        focused = focused,
        focus = focus,
        onCollapse = {
            focused = false
            expandedOnTap = false
        },
    )
    LaunchedEffect(expanded) {
        onExpandedChange(expanded)
    }

    Column(
        modifier = modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
    ) {
        if (!problem.isNullOrBlank()) {
            ReplyProblemNotice(problem = problem, floating = floating)
        }
        if (!expanded) {
            CompactIdleComposerBar(
                hint = hint,
                canAdd = editable && room > 0,
                busy = busy,
                sendDim = !enabled || (!canSend && !busy),
                enabled = editable,
                compactChip = compactChip,
                onExpand = { expandedOnTap = true },
                onOpenAttach = { attaching = true },
                onSend = tapSend,
            )
        } else {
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
                    focusOnShow = expandedOnTap,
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
private fun CompactIdleComposerBar(
    hint: String,
    canAdd: Boolean,
    busy: Boolean,
    sendDim: Boolean,
    enabled: Boolean,
    compactChip: (@Composable () -> Unit)?,
    onExpand: () -> Unit,
    onOpenAttach: () -> Unit,
    onSend: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(COMPACT_PILL_RADIUS)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = COMPACT_BAR_HEIGHT)
                .clip(shape)
                .background(palette.composer)
                .border(1.dp, palette.borderStrong, shape)
                .clickable(enabled = enabled, role = Role.Button, onClick = onExpand)
                .padding(horizontal = 6.dp, vertical = 5.dp),
    ) {
        IconActionButton(
            onClick = {
                haptics.select()
                onOpenAttach()
            },
            contentDescription = "Add photos or files",
            enabled = canAdd,
            tint = palette.inkDim,
            modifier = Modifier.size(34.dp).alpha(if (canAdd) 1f else 0.4f),
        ) {
            BrandMark(PhoneIcons.Plus, size = 18.dp)
        }
        compactChip?.invoke()
        Text(
            text = hint,
            style = SikemuxTheme.typography.ui(14.5f),
            color = palette.inkFaint,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        SendCircle(busy = busy, dim = sendDim, onClick = onSend)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CollapseOnImeDismissEffect(
    draft: ComposerDraft,
    compactWhenIdle: Boolean,
    focused: Boolean,
    focus: ComposerFocus,
    onCollapse: () -> Unit,
) {
    var sawIme by remember(draft) { mutableStateOf(false) }
    val imeVisible = WindowInsets.isImeVisible
    LaunchedEffect(imeVisible) {
        if (imeVisible) {
            sawIme = true
        } else if (sawIme && compactWhenIdle && !hasComposerContent(draft)) {
            sawIme = false
            onCollapse()
            focus.clear()
        }
    }
    LaunchedEffect(focused, draft.text, draft.attachments.size, draft.chips.size) {
        if (!focused && !hasComposerContent(draft)) onCollapse()
    }
}

private fun hasComposerContent(draft: ComposerDraft): Boolean =
    draft.text.isNotEmpty() || draft.attachments.isNotEmpty() || draft.chips.isNotEmpty()

private fun shouldExpandComposer(
    compactWhenIdle: Boolean,
    focused: Boolean,
    expandedOnTap: Boolean,
    draft: ComposerDraft,
    problem: String?,
    busy: Boolean,
): Boolean =
    !compactWhenIdle ||
        focused ||
        expandedOnTap ||
        hasComposerContent(draft) ||
        !problem.isNullOrBlank() ||
        busy

private val COMPACT_BAR_HEIGHT = 48.dp
private val COMPACT_PILL_RADIUS = 22.dp

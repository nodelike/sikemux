package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.chat.composer.ComposerDraft
import com.nodelike.sikemux.chat.composer.ComposerFocus
import com.nodelike.sikemux.chat.composer.DraftReplyComposer
import com.nodelike.sikemux.chat.composer.ReplyComposer
import com.nodelike.sikemux.chat.composer.ephemeralComposerDraft
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun StoryDeckComposer(
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    canAnswer: Boolean,
    hostFiles: HostFiles?,
    onExpandedChange: (Boolean) -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val mode = remember(call, draft.explicitChosen) { StoryDeckRules.composerMode(call, draft.explicitChosen) }
    val hint = remember(call, mode) { StoryDeckRules.composerHint(call, mode) }

    if (mode == DeckComposerMode.SecretAnswer) {
        SecretDeckComposer(store, core, call, draft, hint, canAnswer, modifier)
        return
    }

    val scope = rememberCoroutineScope()
    val composerDraft = remember(call.id) { ephemeralComposerDraft(scope) }
    val focus = remember(call.id) { ComposerFocus() }

    LaunchedEffect(composerDraft.text) {
        if (composerDraft.text != draft.typed) {
            store.edit(call.id) { it.copy(typed = composerDraft.text, problem = null) }
        }
    }

    val hasText = composerDraft.text.isNotBlank()
    val hasFiles = composerDraft.attachments.isNotEmpty()
    val hasWordsOrPick = composerCanSubmit(mode, draft.explicitChosen, hasText)
    val canSend = canAnswer && !draft.sending && hasWordsOrPick
    val footerNote = remember(mode, hasText, hasFiles) { StoryDeckRules.composerFooterNote(mode, hasText, hasFiles) }

    val compactBoundChip: (@Composable () -> Unit)? =
        if (mode == DeckComposerMode.WithPick || mode == DeckComposerMode.DoOptionBound) {
            {
                BoundPickChip(
                    call = call,
                    explicitChoice = draft.explicitChosen,
                    compact = true,
                    onDropPick = {
                        Haptics.select()
                        store.edit(call.id) { it.clearExplicit() }
                    },
                )
            }
        } else {
            null
        }

    DraftReplyComposer(
        draft = composerDraft,
        focus = focus,
        hint = hint,
        canSend = canSend,
        onSend = {
            dispatchDeckSend(
                store = store,
                core = core,
                call = call,
                draft = draft,
                mode = mode,
                canAnswer = canAnswer,
                hasWordsOrPick = hasWordsOrPick,
                composerDraft = composerDraft,
                focus = focus,
            )
        },
        onProblem = { message -> store.edit(call.id) { it.copy(problem = message) } },
        problem = draft.problem ?: if (!canAnswer) CallWords.NOT_CONNECTED else null,
        busy = draft.sending,
        enabled = canAnswer,
        allowSendTapWhenDim = hasFiles && !canSend && canAnswer,
        floating = true,
        core = core,
        hostFiles = hostFiles,
        footerNote = footerNote,
        compactWhenIdle = true,
        compactChip = compactBoundChip,
        onExpandedChange = onExpandedChange,
        topStrip = {
            StoryComposerBindingStrip(
                call = call,
                mode = mode,
                explicitChoice = draft.explicitChosen,
                onBindPick = { optionId ->
                    Haptics.select()
                    store.edit(call.id) { it.chooseExplicit(optionId, call) }
                },
                onDropPick = {
                    Haptics.select()
                    store.edit(call.id) { it.clearExplicit() }
                },
            )
        },
        modifier = modifier,
    )
}

@Composable
private fun SecretDeckComposer(
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    hint: String,
    canAnswer: Boolean,
    modifier: Modifier,
) {
    ReplyComposer(
        text = draft.typed,
        hint = hint,
        canSend = canAnswer && !draft.sending && draft.typed.isNotBlank(),
        onText = { typed -> store.edit(call.id) { it.copy(typed = typed, problem = null) } },
        onSend = {
            val words = draft.typed.trim()
            if (words.isEmpty() || !canAnswer || draft.sending) return@ReplyComposer
            store.answer(core, call, AnswerCallParams(id = call.id, words = words))
        },
        problem = draft.problem ?: if (!canAnswer) CallWords.NOT_CONNECTED else null,
        secret = true,
        secretFooter = if (draft.typed.isNotEmpty()) CallWords.hidden(draft.typed) else "Sent privately",
        busy = draft.sending,
        enabled = canAnswer,
        floating = true,
        modifier = modifier,
    )
}

private fun composerCanSubmit(
    mode: DeckComposerMode,
    explicitChosen: List<String>,
    hasText: Boolean,
): Boolean =
    when (mode) {
        DeckComposerMode.WithPick, DeckComposerMode.DoOptionBound ->
            hasText || (CallWords.NOT_DOING_ID !in explicitChosen)
        else -> hasText
    }

private fun dispatchDeckSend(
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    mode: DeckComposerMode,
    canAnswer: Boolean,
    hasWordsOrPick: Boolean,
    composerDraft: ComposerDraft,
    focus: ComposerFocus,
) {
    val trimmed = composerDraft.text.trim()
    val files = composerDraft.attachments
    if (!canAnswer || draft.sending) {
        Haptics.errorReject()
        return
    }
    if (!hasWordsOrPick && files.isNotEmpty()) {
        val notice = if (call.options.isEmpty()) CallWords.FILES_NEED_WORDS else CallWords.FILES_NEED_CHOICE_OR_WORDS
        store.edit(call.id) { it.copy(problem = notice) }
        Haptics.errorReject()
        return
    }
    when (mode) {
        DeckComposerMode.HeldQuestion, DeckComposerMode.DoMessageOpen -> {
            store.deck.sendNoteWithoutApproving(
                core = core,
                call = call,
                text = trimmed,
                attachments = files,
                onDone = {
                    composerDraft.clear()
                    focus.clear()
                },
                onError = {},
            )
        }
        DeckComposerMode.WithPick, DeckComposerMode.DoOptionBound -> {
            val chosen = draft.explicitChosen
            val params =
                if (call.multi == true) {
                    AnswerCallParams(id = call.id, options = chosen, note = trimmed.ifEmpty { null })
                } else {
                    AnswerCallParams(id = call.id, option = chosen.firstOrNull(), note = trimmed.ifEmpty { null })
                }
            val chosenLabel =
                chosen.firstOrNull()?.let { id -> call.options.firstOrNull { it.id == id }?.label } ?: "Answered"
            val summary = "Picked: $chosenLabel"
            composerDraft.clear()
            focus.clear()
            if (StoryDeckRules.canSwipeApprove(call)) {
                store.deck.commitWithUndo(core, call, params, summary, files)
            } else {
                store.deck.recordImmediateDecision(core, call, summary)
                store.answer(core, call, params, files)
            }
        }
        DeckComposerMode.OfferPick, DeckComposerMode.PlainNoteOnly -> {
            val params = AnswerCallParams(id = call.id, words = trimmed)
            composerDraft.clear()
            focus.clear()
            store.deck.commitWithUndo(core, call, params, "Sent note", files)
        }
        DeckComposerMode.SecretAnswer -> Unit
    }
}

@Composable
private fun StoryComposerBindingStrip(
    call: PersonCall,
    mode: DeckComposerMode,
    explicitChoice: List<String>,
    onBindPick: (String) -> Unit,
    onDropPick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    when (mode) {
        DeckComposerMode.WithPick, DeckComposerMode.DoOptionBound -> {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s0),
            ) {
                BoundPickChip(
                    call = call,
                    explicitChoice = explicitChoice,
                    compact = false,
                    onDropPick = onDropPick,
                )
            }
        }
        DeckComposerMode.OfferPick -> {
            val pick = StoryDeckRules.pickOption(call) ?: return
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s0),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
                    modifier =
                        Modifier
                            .clip(shape)
                            .background(palette.raised)
                            .border(1.dp, palette.borderStrong, shape)
                            .clickable(role = Role.Button) { onBindPick(pick.id) }
                            .padding(horizontal = SikemuxSpace.s2, vertical = 4.dp),
                ) {
                    BrandMark(vector = PhoneIcons.Plus, size = 11.dp, tint = palette.secondary)
                    Text(
                        text = "Add pick: ${StoryDeckRules.shortLabel(pick)}",
                        style = typography.ui(12f, FontWeight.Medium),
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
        DeckComposerMode.HeldQuestion -> BindingInfoChip(text = "Question, stays held", accent = palette.warn)
        DeckComposerMode.DoMessageOpen -> BindingInfoChip(text = "Message, ask stays open", accent = palette.secondary)
        DeckComposerMode.PlainNoteOnly, DeckComposerMode.SecretAnswer -> Unit
    }
}

@Composable
private fun BoundPickChip(
    call: PersonCall,
    explicitChoice: List<String>,
    compact: Boolean,
    onDropPick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    val label =
        explicitChoice
            .mapNotNull { id -> call.options.firstOrNull { it.id == id }?.let(StoryDeckRules::shortLabel) }
            .joinToString(", ")
            .ifEmpty { "Selected" }
    val text = if (compact) label else "With pick: $label"
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier =
            Modifier
                .clip(shape)
                .background(palette.accentSoft)
                .border(1.dp, palette.accent.copy(alpha = 0.55f), shape)
                .padding(horizontal = SikemuxSpace.s2, vertical = 4.dp),
    ) {
        Text(
            text = text,
            style = typography.ui(12f, FontWeight.SemiBold),
            color = palette.accent,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        BrandMark(
            vector = PhoneIcons.Close,
            size = 11.dp,
            tint = palette.accent,
            contentDescription = "Drop pick",
            modifier =
                Modifier.size(16.dp).clickable(role = Role.Button, onClick = onDropPick).padding(2.dp),
        )
    }
}

@Composable
private fun BindingInfoChip(
    text: String,
    accent: Color,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    Row(modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s0)) {
        Text(
            text = text,
            style = SikemuxTheme.typography.ui(11.5f, FontWeight.Medium),
            color = accent,
            modifier =
                Modifier
                    .clip(shape)
                    .background(palette.raised)
                    .border(1.dp, palette.border, shape)
                    .padding(horizontal = SikemuxSpace.s2, vertical = 3.dp),
        )
    }
}

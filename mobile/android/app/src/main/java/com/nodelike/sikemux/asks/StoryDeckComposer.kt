package com.nodelike.sikemux.asks

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import com.nodelike.sikemux.chat.composer.AskInChat
import com.nodelike.sikemux.chat.composer.ComposerDraft
import com.nodelike.sikemux.chat.composer.ComposerFocus
import com.nodelike.sikemux.chat.composer.DraftReplyComposer
import com.nodelike.sikemux.chat.composer.ephemeralComposerDraft
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.voice.DictationTarget

@Composable
internal fun StoryDeckComposer(
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    canAnswer: Boolean,
    hostFiles: HostFiles?,
    onEngagedChange: (Boolean) -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val hint = remember(call) { StoryDeckRules.composerHint(call) }

    val scope = rememberCoroutineScope()
    val composerDraft = remember(call.id) { ephemeralComposerDraft(scope).also { it.write(draft.typed) } }
    val focus = remember(call.id) { ComposerFocus() }

    LaunchedEffect(composerDraft.text) {
        if (composerDraft.text != draft.typed) {
            store.edit(call.id) { it.copy(typed = composerDraft.text, problem = null) }
        }
    }

    val hasText = composerDraft.text.isNotBlank()
    val hasFiles = composerDraft.attachments.isNotEmpty()
    val hasWordsOrPick = hasText || draft.explicitChosen.isNotEmpty()
    val open = canAnswer && !draft.sending
    val canSend = open && hasWordsOrPick

    DraftReplyComposer(
        draft = composerDraft,
        focus = focus,
        target = DictationTarget.ask(core, call.id, call.asker.agentId.ifBlank { null }),
        hint = hint,
        canSend = canSend,
        onSend = {
            dispatchDeckSend(
                store = store,
                core = core,
                call = call,
                draft = draft,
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
        hostFiles = hostFiles,
        onEngagedChange = onEngagedChange,
        onDictationKept = { store.edit(call.id) { it.copy(typed = composerDraft.text) } },
        askInChat =
            AskInChat(enabled = open && (hasText || hasFiles)) {
                // Puts the words in the asker's chat and leaves the ask open.
                store.deck.sendNoteWithoutApproving(
                    core = core,
                    call = call,
                    text = composerDraft.text,
                    attachments = composerDraft.attachments,
                    onDone = {
                        composerDraft.clear()
                        focus.clear()
                    },
                    onError = {},
                )
            },
        modifier = modifier,
    )
}

private fun dispatchDeckSend(
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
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
    composerDraft.clear()
    focus.clear()
    val chosen = draft.explicitChosen
    if (chosen.isEmpty()) {
        val summary = "Sent your answer to @${call.asker.name.removePrefix("@")}"
        store.deck.commitWithUndo(core, call, AnswerCallParams(id = call.id, words = trimmed), summary, files)
        return
    }
    val params =
        if (call.multi == true) {
            AnswerCallParams(id = call.id, options = chosen, note = trimmed.ifEmpty { null })
        } else {
            AnswerCallParams(id = call.id, option = chosen.firstOrNull(), note = trimmed.ifEmpty { null })
        }
    val chosenLabel = call.options.firstOrNull { it.id == chosen.first() }?.label ?: "Answered"
    val summary = "Picked: $chosenLabel"
    if (StoryDeckRules.answersWithUndo(call)) {
        store.deck.commitWithUndo(core, call, params, summary, files)
    } else {
        store.deck.recordImmediateDecision(core, call, summary)
        store.answer(core, call, params, files)
    }
}

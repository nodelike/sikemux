package com.nodelike.sikemux.asks

import androidx.compose.runtime.Composable
import androidx.compose.ui.platform.LocalUriHandler
import com.nodelike.sikemux.browser.BrowserTakeoverSheet
import com.nodelike.sikemux.browser.HandBack
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall

@Composable
internal fun StoryDeckOverlays(
    hub: Hub,
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    crew: AskCrew,
    whyOpen: Boolean,
    snoozeOpen: Boolean,
    takeoverOpen: Boolean,
    onDismissWhy: () -> Unit,
    onDismissSnooze: () -> Unit,
    onDismissTakeover: () -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenArtifact: (core: String, pageId: String, title: String) -> Unit,
) {
    val uriHandler = LocalUriHandler.current
    if (whyOpen) {
        StoryWhySheet(
            call = call,
            crew = crew,
            onOpenLink = { url -> runCatching { uriHandler.openUri(url) } },
            onOpenAgent = { agentId ->
                onDismissWhy()
                onOpenChat(core, agentId)
            },
            onOpenArtifact = { pageId, title -> onOpenArtifact(core, pageId, title) },
            onDismiss = onDismissWhy,
        )
    }
    if (snoozeOpen) {
        AskSnoozeSheet(
            store = store,
            core = core,
            nextDeckAtMs = store.deck.nextDeckAtMs(core),
            onDismiss = onDismissSnooze,
            onPick = { until ->
                onDismissSnooze()
                store.deck.recordImmediateDecision(core, call, "Snoozed", snoozed = true)
                store.snooze(core, call, until)
            },
        )
    }
    val liveTab = call.tab
    if (takeoverOpen && liveTab != null) {
        BrowserTakeoverSheet(
            hub = hub,
            core = core,
            agentId = liveTab.agentId,
            tabId = liveTab.tabId,
            onClose = onDismissTakeover,
            handBack =
                HandBack(askerName = call.asker.name) {
                    onDismissTakeover()
                    commitDeckPrimary(
                        store = store,
                        core = core,
                        call = call,
                        draft = draft,
                        canAnswer = store.canAnswer(core),
                        optionOverride = CallWords.DONE_ID,
                        useUndo = false,
                    )
                },
        )
    }
}

internal fun commitDeckPrimary(
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    canAnswer: Boolean,
    optionOverride: String? = null,
    useUndo: Boolean = StoryDeckRules.answersWithUndo(call),
) {
    if (!canAnswer || draft.sending) return
    val option =
        optionOverride?.let { id -> call.options.firstOrNull { it.id == id } }
            ?: StoryDeckRules.primaryOption(call, draft.explicitChosen)
    val note = draft.typed.trim().ifEmpty { null }
    val params =
        when {
            call.kind == CallKind.LOOK -> AnswerCallParams(id = call.id, option = CallWords.SEEN_ID)
            option != null -> AnswerCallParams(id = call.id, option = option.id, note = note)
            else -> return
        }
    val summary =
        when {
            call.kind == CallKind.LOOK -> "Marked seen"
            option != null -> "Picked: ${StoryDeckRules.shortLabel(option)}"
            else -> "Answered"
        }
    if (useUndo) {
        store.deck.commitWithUndo(core, call, params, summary, draft.attachments)
    } else {
        store.deck.recordImmediateDecision(core, call, summary)
        store.answer(core, call, params, draft.attachments)
    }
}

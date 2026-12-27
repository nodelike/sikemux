package com.nodelike.sikemux.asks

import androidx.compose.runtime.Composable
import androidx.compose.ui.platform.LocalUriHandler
import com.nodelike.sikemux.browser.BrowserTakeoverSheet
import com.nodelike.sikemux.browser.HandBack
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.CallFront
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall

@Composable
internal fun StoryDeckOverlays(
    hub: Hub,
    store: CallStore,
    core: String,
    call: PersonCall,
    crew: AskCrew,
    whyOpen: Boolean,
    snoozeOpen: Boolean,
    takeoverOpen: Boolean,
    frontTab: CallFront.Tab?,
    onDismissWhy: () -> Unit,
    onDismissSnooze: () -> Unit,
    onDismissTakeover: () -> Unit,
    onDismissFrontTab: () -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenArtifact: (core: String, pageId: String, title: String) -> Unit,
) {
    val uriHandler = LocalUriHandler.current
    if (whyOpen) {
        StoryWhySheet(
            call = call,
            crew = crew,
            onOpenLink = { url ->
                openAskLink(url, uriHandler) { pageId ->
                    onDismissWhy()
                    onOpenArtifact(core, pageId, "")
                }
            },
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
                    store.deck.recordImmediateDecision(core, call, "Handed back")
                    store.answer(core, call, AnswerCallParams(id = call.id, words = "Done"))
                },
        )
    } else if (frontTab != null) {
        BrowserTakeoverSheet(
            hub = hub,
            core = core,
            agentId = frontTab.agentId,
            tabId = frontTab.tabId,
            onClose = onDismissFrontTab,
            handBack = null,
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
            ?: return
    val note = draft.typed.trim().ifEmpty { null }
    val params = AnswerCallParams(id = call.id, option = option.id, note = note)
    val summary = "Picked: ${StoryDeckRules.shortLabel(option)}"
    if (useUndo) {
        store.deck.commitWithUndo(core, call, params, summary, draft.attachments)
    } else {
        store.deck.recordImmediateDecision(core, call, summary)
        store.answer(core, call, params, draft.attachments)
    }
}

package com.nodelike.sikemux.app

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.asks.CallWords
import com.nodelike.sikemux.chat.composer.Composer
import com.nodelike.sikemux.chat.composer.ComposerChat
import com.nodelike.sikemux.chat.composer.ComposerDraft
import com.nodelike.sikemux.chat.composer.ComposerFocus
import com.nodelike.sikemux.chat.composer.ComposerSession
import com.nodelike.sikemux.chat.composer.ComposerSlots
import com.nodelike.sikemux.chat.composer.MentionSearch
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.home.AwaySheet
import com.nodelike.sikemux.home.AwayToastController
import com.nodelike.sikemux.stash.Stash
import com.nodelike.sikemux.stash.StashMenu
import com.nodelike.sikemux.stash.StashPicker
import com.nodelike.sikemux.stash.StashedToast
import kotlinx.coroutines.launch

@Composable
internal fun ChatComposerArea(
    core: String,
    container: AppContainer,
    draft: ComposerDraft,
    composerSession: ComposerSession,
    mentions: MentionSearch,
    composerChat: ComposerChat,
    focus: ComposerFocus,
    stash: Stash,
    openCalls: List<PersonCall>,
    stashedPromptId: String?,
    onClearStashed: () -> Unit,
    onOpenStashPicker: () -> Unit,
    onStashed: (String) -> Unit,
    onSent: () -> Unit = {},
    onRecent: (() -> Unit)? = null,
) {
    val scope = rememberCoroutineScope()
    val stashQuery by remember(draft) { derivedStateOf { activeStashQuery(draft.text) } }
    Column(modifier = Modifier.fillMaxWidth()) {
        if (stashedPromptId != null) {
            Box(Modifier.fillMaxWidth().padding(horizontal = 10.dp), contentAlignment = Alignment.Center) {
                StashedToast(
                    stashed = stashedPromptId,
                    onUndo = { id ->
                        onClearStashed()
                        scope.launch {
                            runCatching { composerSession.unstashPrompt(id) }
                                .onFailure { composerSession.notice = problemOf(it) }
                        }
                    },
                )
            }
        }
        stashQuery?.let { query ->
            StashMenu(
                stash = stash,
                query = query,
                onPick = { item ->
                    draft.write(stripTrailingStashToken(draft.text))
                    composerSession.attachStash(listOf(item.id))
                },
                modifier = Modifier.padding(horizontal = 10.dp),
            )
        }
        Composer(
            session = composerSession,
            mentions = mentions,
            chat = composerChat,
            focus = focus,
            onSent = onSent,
            hostFiles = container.hostFiles,
            slots =
                ComposerSlots(
                    calls =
                        if (openCalls.isNotEmpty()) {
                            { OpenCallsDock(openCalls) { callId -> container.router.push(Route.Call(core, callId)) } }
                        } else {
                            null
                        },
                    onRecent = onRecent,
                    onPickFromStash = onOpenStashPicker,
                    onStashed = onStashed,
                ),
        )
    }
}

@Composable
internal fun ChatHostOverlays(
    core: String,
    container: AppContainer,
    draft: ComposerDraft,
    composerSession: ComposerSession,
    shownAgent: AgentShown?,
    stashPickerOpen: Boolean,
    awaySheetOpen: Boolean,
    awayToast: AwayToastController,
    onDismissStash: () -> Unit,
    onStashed: (String) -> Unit,
    onDismissAway: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    if (stashPickerOpen) {
        val canStash = draft.text.isNotBlank() || draft.attachments.isNotEmpty()
        StashPicker(
            store = container.stashStore,
            chosen = emptyList(),
            onToggle = { item ->
                onDismissStash()
                composerSession.attachStash(listOf(item.id))
            },
            onAddNew = { items ->
                onDismissStash()
                composerSession.attachStash(items.map { it.id })
            },
            onClose = onDismissStash,
            onStashPrompt =
                if (canStash) {
                    {
                        onDismissStash()
                        scope.launch {
                            runCatching { composerSession.stashPrompt() }
                                .onSuccess(onStashed)
                                .onFailure { composerSession.notice = problemOf(it) }
                        }
                    }
                } else {
                    null
                },
        )
    }
    if (awaySheetOpen && shownAgent != null) {
        AwaySheet(core, shownAgent, container.hub, awayToast, onDismiss = onDismissAway)
    }
}

@Composable
private fun OpenCallsDock(
    calls: List<PersonCall>,
    onOpen: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val first = calls.first()
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(bottom = SikemuxSpace.s2)
                .clip(shape)
                .background(palette.warn.copy(alpha = 0.14f))
                .border(1.dp, palette.warn.copy(alpha = 0.4f), shape)
                .clickable { onOpen(first.id) }
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2),
    ) {
        BrandMark(PhoneIcons.Message, size = 15.dp, tint = palette.warn)
        Text(
            text = CallWords.headline(first),
            style = SikemuxTheme.typography.ui(13.5f),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (calls.size > 1) Text("+${calls.size - 1}", style = SikemuxTheme.typography.meta, color = palette.warn)
    }
}

private fun activeStashQuery(text: String): String? {
    val token = text.substringAfterLast(' ').substringAfterLast('\n').substringAfterLast('\t')
    return if (token.startsWith("&")) token.drop(1) else null
}

private fun stripTrailingStashToken(text: String): String {
    val idx = text.lastIndexOfAny(charArrayOf(' ', '\n', '\t'))
    return if (idx < 0) "" else text.substring(0, idx + 1)
}

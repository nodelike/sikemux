package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.RecentModel
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.ComposerDictation
import com.nodelike.sikemux.voice.ComposerVoiceBanner
import com.nodelike.sikemux.voice.DictationPromise
import com.nodelike.sikemux.voice.dictationIn

private val PULL_UP = 18.dp

// What the chat screen knows about the chat that the composer draws but does not hold.
@Immutable
data class ComposerChat(
    val provider: String,
    val catalog: List<CatalogAgent>,
    val hostName: String,
    val placeholder: String = "Message",
    // Sending while the turn runs steers into it rather than waiting behind it.
    val steers: Boolean = false,
    val watchOnly: Boolean = false,
    // The host is out of reach, so a message is kept until it is back.
    val offline: Boolean = false,
    // The agents the host can start, each once, for handing the chat over.
    val agents: List<String> = emptyList(),
    val recent: List<RecentModel> = emptyList(),
)

// What the chat screen draws in and around the composer, and what it does when asked.
@Stable
class ComposerSlots(
    // The chat's calls waiting on the person, docked above the composer while no permission is.
    val calls: (@Composable () -> Unit)? = null,
    // What is still going, on the composer's top edge while nothing more urgent is.
    val strip: (@Composable () -> Unit)? = null,
    // Where the chat runs, said quietly under the box.
    val place: (@Composable () -> Unit)? = null,
    // Pulling an empty composer up opens what was sent before; absent when nothing was.
    val onRecent: (() -> Unit)? = null,
    val onPickFromStash: (() -> Unit)? = null,
    // The whole draft went to the stash as the prompt with this id, for the screen to offer Undo.
    val onStashed: (String) -> Unit = {},
)

// The bottom of a chat: what waits on the person docked above, the menus over it, and the box with its bar of attach,
// stash, YOLO, model and effort, context, and send or stop.
@Composable
fun Composer(
    session: ComposerSession,
    mentions: MentionSearch,
    chat: ComposerChat,
    focus: ComposerFocus,
    onSent: () -> Unit,
    modifier: Modifier = Modifier,
    slots: ComposerSlots = ComposerSlots(),
    hostFiles: HostFiles? = null,
) {
    Column(modifier.fillMaxWidth().padding(start = 10.dp, end = 10.dp, top = SikemuxSpace.s2, bottom = 6.dp)) {
        if (chat.watchOnly) {
            if (!PermissionBanner(session, chat)) {
                slots.calls?.invoke()
                slots.strip?.invoke()
            }
            Watching()
        } else {
            Writing(session, mentions, chat, focus, onSent, slots, hostFiles)
        }
        slots.place?.invoke()
    }
}

@Composable
private fun PermissionBanner(
    session: ComposerSession,
    chat: ComposerChat,
): Boolean {
    val requests = session.permissions
    if (requests.isEmpty()) return false
    PermissionDock(
        requests = requests,
        agentLabel = AgentLooks.label(chat.catalog, chat.provider),
        answering = session.answering,
        onAnswer = { requestId, optionId -> session.answer(requestId, optionId) },
        modifier = Modifier.padding(bottom = SikemuxSpace.s2),
    )
    return true
}

@Composable
private fun Watching() {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.composer)
                .border(1.dp, palette.border, shape)
                .padding(14.dp),
    ) {
        BrandMark(PhoneIcons.Eye, size = 17.dp, tint = palette.inkDim)
        Text("Watching", style = SikemuxTheme.typography.ui(13.5f), color = palette.inkDim)
    }
}

@Composable
private fun Writing(
    session: ComposerSession,
    mentions: MentionSearch,
    chat: ComposerChat,
    focus: ComposerFocus,
    onSent: () -> Unit,
    slots: ComposerSlots,
    hostFiles: HostFiles?,
) {
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val draft = session.draft
    val sender = remember(session, focus) { ComposerSender(session, focus, scope, haptics) }
    sender.chat = chat
    sender.onSent = onSent
    sender.onStashed = slots.onStashed
    var adding by remember { mutableStateOf(false) }
    var configuring by remember { mutableStateOf(false) }
    var focused by remember { mutableStateOf(false) }
    val sendable by remember(sender) { derivedStateOf { sender.sendable } }
    val empty by remember(draft) { derivedStateOf { draft.text.isEmpty() } }

    val hasPermissions = PermissionBanner(session, chat)
    if (!hasPermissions) slots.calls?.invoke()
    val menus = Menus(session, mentions)
    ComposerVoiceBanner()
    val dictation = dictationIn(session.core, session.agentId)
    session.notice?.let { Notice(it) }
    if (!hasPermissions && !menus) slots.strip?.invoke()
    if (dictation != null) DictationPromise(dictation)

    val onRecent by rememberUpdatedState(slots.onRecent)
    ComposerCard(
        focused = focused,
        borderColor = edge(session, dictating = dictation != null, focused = focused),
        modifier =
            Modifier
                .pullUp(empty && dictation == null && slots.onRecent != null) {
                    haptics.pullThreshold()
                    onRecent?.invoke()
                }.onFocusChanged { focused = it.hasFocus },
    ) {
        if (draft.attachments.isNotEmpty() || draft.chips.isNotEmpty()) {
            ComposerAttachments(
                attachments = draft.attachments,
                onRemove = session::removeAttachment,
                onRetry = sender::send,
                chips = draft.chips,
                onRemoveChip = draft::removeChip,
                core = session.core,
                hostFiles = hostFiles,
            )
        }
        if (dictation != null) {
            ComposerDictation(dictation, kept = draft.text)
            return@ComposerCard
        }
        ComposerInput(
            draft = draft,
            focus = focus,
            onPaste = { session.attach(it, focus.caret) },
            placeholder = chat.placeholder,
        )
        ComposerBar(
            session = session,
            chat = chat,
            sendable = sendable,
            onAdd = { adding = true },
            onConfigure = {
                configuring = true
                session.readModels()
            },
            onSend = sender::send,
            onStashPrompt = sender::stashPrompt,
        )
    }

    AttachSheet(
        shown = adding,
        room = LIMITS.MAX_ATTACHMENTS.toInt() - draft.attachments.size,
        onDismissRequest = { adding = false },
        onAttach = { session.attach(it, focus.caret) },
        onProblem = { session.notice = it },
        onPickFromStash = slots.onPickFromStash,
        onStashPrompt = if (sendable && !draft.uploading) sender::stashPrompt else null,
    )
    if (configuring) Settings(session, chat) { configuring = false }
}

@Composable
private fun edge(
    session: ComposerSession,
    dictating: Boolean,
    focused: Boolean,
): Color {
    val palette = SikemuxTheme.palette
    return when {
        dictating -> palette.borderStrong
        session.permissionMode == PermissionMode.BYPASS -> palette.accent.copy(alpha = YOLO_EDGE_ALPHA)
        focused -> palette.borderSelected
        else -> palette.border
    }
}

// The slash commands or the things to name that match what is typed, answering whether any menu is up.
@Composable
private fun Menus(
    session: ComposerSession,
    mentions: MentionSearch,
): Boolean {
    val draft = session.draft
    val text = draft.text
    val matches = SlashCommands.matching(session.head?.commands.orEmpty(), text)
    if (matches.isNotEmpty()) {
        CommandRows(matches, onPick = { draft.write("/${it.name} ") }, Modifier.padding(bottom = SikemuxSpace.s2))
    }
    val typed = Mentions.typed(text, draft.tokens) ?: return matches.isNotEmpty()
    LaunchedEffect(typed) { mentions.ask(typed) }
    MentionMenu(
        typed = typed,
        found = mentions.rows(typed),
        onScope = { trigger ->
            draft.write(text.substring(0, typed.start) + trigger.mark + text.substring(typed.start + 1))
        },
        modifier = Modifier.padding(bottom = SikemuxSpace.s2),
    )
    return true
}

@Composable
private fun Settings(
    session: ComposerSession,
    chat: ComposerChat,
    onDismiss: () -> Unit,
) {
    val head = session.head ?: return
    ConfigSheet(
        provider = chat.provider,
        catalog = chat.catalog,
        model = session.picked(head.model),
        effort = session.picked(head.effort),
        speed = session.picked(head.speed),
        onPick = { picker, value ->
            session.setConfig(picker.id, value)
            if (picker.id == head.model?.id) onDismiss()
        },
        onDismissRequest = onDismiss,
        agents = chat.agents,
        onAgent = {
            onDismiss()
            session.handOff(it)
        },
        usage = head.usage,
        unread = head.modelsUnread,
        hostName = chat.hostName,
        expiredCache = session.expiredCache,
        onSummarise = session::setSummarise,
        recent = chat.recent,
    )
}

@Composable
private fun Notice(text: String) {
    Text(
        text,
        style = SikemuxTheme.typography.ui(13f),
        color = SikemuxTheme.palette.danger,
        modifier = Modifier.fillMaxWidth().padding(start = 4.dp, end = 4.dp, bottom = SikemuxSpace.s2),
    )
}

// Calls `onPull` once each time the box is drawn up far enough, while `enabled`.
private fun Modifier.pullUp(
    enabled: Boolean,
    onPull: () -> Unit,
): Modifier {
    if (!enabled) return this
    return pointerInput(Unit) {
        val needed = PULL_UP.toPx()
        var pulled = 0f
        var fired = false
        detectVerticalDragGestures(
            onDragStart = {
                pulled = 0f
                fired = false
            },
        ) { _, amount ->
            pulled -= amount
            if (!fired && pulled > needed) {
                fired = true
                onPull()
            }
        }
    }
}

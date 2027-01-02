package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.isImeVisible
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
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.chat.dock.DockFrame
import com.nodelike.sikemux.chat.dock.DockMoment
import com.nodelike.sikemux.chat.dock.DockPart
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.core.RecentModel
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.DictationTarget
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
    val project: String? = null,
    // The connected provider paying for the chat's turns, when one is.
    val paidBy: String? = null,
)

// What the chat screen draws in and around the composer, and what it does when asked.
@Stable
class ComposerSlots(
    // The chat's calls waiting on the person, docked above the composer while no permission is.
    val calls: (@Composable () -> Unit)? = null,
    // What is going on around the chat, docked under those.
    val tray: (@Composable (DockMoment) -> Unit)? = null,
    // Where the chat runs, said quietly under the box.
    val place: (@Composable () -> Unit)? = null,
    // Pulling an empty composer up opens what was sent before; absent when nothing was.
    val onRecent: (() -> Unit)? = null,
)

// The bottom of a chat: what waits on the person docked above, the menus over it, and the box with its bar of attach,
// YOLO, model and effort, context, and send or stop.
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
            ComposerDock(session, slots)
            Watching()
        } else {
            Writing(session, mentions, chat, focus, onSent, slots, hostFiles)
        }
        slots.place?.invoke()
    }
}

// One dock on the composer's top edge: the permission or else the calls, then what is going on. Under the keyboard a
// permission keeps it to itself.
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ComposerDock(
    session: ComposerSession,
    slots: ComposerSlots,
    covered: Boolean = false,
) {
    val requests = session.permissions
    val asked = requests.isNotEmpty()
    val calls = slots.calls.takeIf { !asked && !covered }
    val tray = slots.tray.takeIf { !covered && !(asked && WindowInsets.isImeVisible) }
    val parts =
        buildList {
            if (asked) {
                add(
                    DockPart("permission") {
                        PermissionDock(requests, session.answering, onAnswer = session::answer)
                    },
                )
            }
            calls?.let { add(DockPart("calls", it)) }
            tray?.let { add(DockPart("work") { it(DockMoment(permission = asked, calls = calls != null)) }) }
        }
    DockFrame(parts)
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
    val sender = remember(session) { ComposerSender(session, scope, haptics) }
    sender.chat = chat
    sender.onSent = onSent
    var adding by remember { mutableStateOf(false) }
    var configuring by remember { mutableStateOf(false) }
    val sendable by remember(sender) { derivedStateOf { sender.sendable } }
    val empty by remember(draft) { derivedStateOf { draft.text.isEmpty() } }

    val target = remember(session) { DictationTarget.chat(session.core, session.agentId) }
    val menus = Menus(session, mentions)
    val onRecent by rememberUpdatedState(slots.onRecent)
    ComposerBox(
        draft = draft,
        focus = focus,
        target = target,
        placeholder = chat.placeholder,
        onPaste = { session.attach(it, focus.caret) },
        onSend = sender::send,
        cardModifier =
            Modifier.pullUp(empty && dictationIn(target) == null && slots.onRecent != null) {
                haptics.pullThreshold()
                onRecent?.invoke()
            },
        onAdd = { adding = true },
        onRemoveAttachment = session::removeAttachment,
        hostFiles = hostFiles,
        canAdd = !draft.uploading,
        canDictate = !draft.uploading && !chat.offline,
        edge = yoloEdge(session.permissionMode),
        promises = true,
        above = {
            session.notice?.let { Notice(it) }
            ComposerDock(session, slots, covered = menus)
        },
        middle = {
            ChatPickers(session, chat) {
                configuring = true
                session.readModels()
                chat.paidBy?.let { session.readRoute(chat.provider, it, chat.project) }
            }
        },
        primary = { ChatPrimary(session, chat, sendable, sender::send) },
    )

    AttachSheet(
        shown = adding,
        room = LIMITS.MAX_ATTACHMENTS.toInt() - draft.attachments.size,
        onDismissRequest = { adding = false },
        onAttach = { session.attach(it, focus.caret) },
        onProblem = { session.notice = it },
    )
    if (configuring) Settings(session, chat) { configuring = false }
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
    val route = session.route?.takeIf { it.id == chat.paidBy }
    val picked = session.picked(head.model)
    val turned = head.turned
    val model =
        remember(picked, route, chat.paidBy, chat.provider, turned) {
            when {
                picked == null -> null
                chat.paidBy != null -> paidModels(chat.provider, chat.paidBy, picked, route)
                turned -> picked
                else -> ownModels(picked)
            }
        }
    ConfigSheet(
        provider = chat.provider,
        catalog = chat.catalog,
        model = model,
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
        recent =
            remember(model, chat.paidBy, chat.recent) {
                if (model == null || chat.paidBy == null) chat.recent else paidRecent(chat.paidBy, model, chat.recent)
            },
        payer = chat.paidBy?.let { route?.label ?: it },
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

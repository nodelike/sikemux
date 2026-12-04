package com.nodelike.sikemux.artifacts

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.chat.composer.Attachment
import com.nodelike.sikemux.chat.composer.ComposerDraft
import com.nodelike.sikemux.chat.composer.ComposerFocus
import com.nodelike.sikemux.chat.composer.DraftReplyComposer
import com.nodelike.sikemux.chat.composer.ephemeralComposerDraft
import com.nodelike.sikemux.chat.composer.uploadAttachments
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.PromptChatParams
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val ARTIFACT_URI = "sikemux://artifact/"
private const val CALL_URI = "sikemux://call/"
private const val CALL_TITLE_MAX = 240
private const val SENT_BANNER_MS = 3_200L
private const val NOT_CONNECTED = "The host is not connected."

private data class ArtifactReplyTarget(
    val agentId: String,
    val name: String,
    val linkedCall: PersonCall?,
) {
    val handle: String get() = name.trim().removePrefix("@")

    val hint: String
        get() =
            when {
                linkedCall != null && handle.isNotEmpty() -> "Message @$handle about this ask"
                linkedCall != null -> "Message about this ask"
                handle.isNotEmpty() -> "Message @$handle about this artifact"
                else -> "Message about this artifact"
            }
}

private data class SentBanner(
    val agentId: String,
    val label: String,
)

@Composable
fun ArtifactComposerBar(
    hub: Hub,
    item: ArtifactItem,
    desk: String?,
    onOpenChat: ((core: String, agentId: String) -> Unit)? = null,
    onPickAskOption: ((core: String, callId: String, optionId: String) -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    DisposableEffect(hub, item.core) {
        val watch = hub.watch(item.core)
        onDispose { watch.close() }
    }
    val snapshots by hub.snapshots.collectAsStateWithLifecycle()
    val snapshot = snapshots[item.core]
    val watchOnly = hub.device(item.core)?.access == DeviceAccess.WATCH
    if (watchOnly) return

    val target =
        remember(snapshot?.view, snapshot?.isOpen, desk, item.id, item.agentId, item.agent) {
            resolveTarget(snapshot?.view, snapshot?.isOpen == true, desk, item)
        } ?: return

    val isOpen = snapshot?.isOpen == true
    val scope = rememberCoroutineScope()
    val draft = remember(item.key) { ephemeralComposerDraft(scope) }
    val focus = remember(item.key) { ComposerFocus() }
    var sending by remember(item.key) { mutableStateOf(false) }
    var problem by remember(item.key) { mutableStateOf<String?>(null) }
    var problemEdit by remember(item.key) { mutableIntStateOf(-1) }
    var sentBanner by remember(item.key) { mutableStateOf<SentBanner?>(null) }

    val recordProblem: (String) -> Unit = { message ->
        problem = message
        problemEdit = draft.editCount
    }
    val activeProblem = problem?.takeIf { draft.editCount == problemEdit }

    LaunchedEffect(sentBanner) {
        if (sentBanner != null) {
            delay(SENT_BANNER_MS)
            sentBanner = null
        }
    }

    val send: () -> Unit = {
        val heldText = draft.text
        val trimmed = heldText.trim()
        val heldTokens = draft.tokens
        val heldAttachments = draft.attachments
        val hasPayload = trimmed.isNotEmpty() || heldAttachments.isNotEmpty()
        if (!sending && hasPayload) {
            val connection = hub.live(item.core).connection
            if (connection == null) {
                recordProblem(NOT_CONNECTED)
                Haptics.errorReject()
            } else {
                sending = true
                problem = null
                draft.clear()
                focus.clear()
                Haptics.sendMessage()
                scope.launch {
                    val outcome =
                        sendArtifactReply(
                            connection = connection,
                            item = item,
                            target = target,
                            trimmed = trimmed,
                            heldAttachments = heldAttachments,
                        )
                    sending = false
                    if (outcome.problem == null) {
                        val label = if (target.handle.isNotEmpty()) "Sent to @${target.handle}" else "Sent"
                        sentBanner = SentBanner(target.agentId, label)
                    } else {
                        if (draft.text.isEmpty() && draft.attachments.isEmpty()) {
                            draft.putBack(listOf(heldText), outcome.attachments, heldTokens)
                        }
                        recordProblem(outcome.problem)
                        Haptics.errorReject()
                    }
                }
            }
        }
    }

    ArtifactComposerContent(
        core = item.core,
        target = target,
        isOpen = isOpen,
        draft = draft,
        focus = focus,
        sending = sending,
        problem = activeProblem,
        sentBanner = sentBanner,
        onProblem = recordProblem,
        onSend = send,
        onOpenChat = onOpenChat,
        onPickAskOption = onPickAskOption,
        modifier = modifier,
    )
}

@Composable
private fun ArtifactComposerContent(
    core: String,
    target: ArtifactReplyTarget,
    isOpen: Boolean,
    draft: ComposerDraft,
    focus: ComposerFocus,
    sending: Boolean,
    problem: String?,
    sentBanner: SentBanner?,
    onProblem: (String) -> Unit,
    onSend: () -> Unit,
    onOpenChat: ((core: String, agentId: String) -> Unit)?,
    onPickAskOption: ((core: String, callId: String, optionId: String) -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    Column(modifier = modifier.fillMaxWidth().background(palette.ground)) {
        Hairline(color = palette.border.copy(alpha = 0.7f))
        if (target.linkedCall != null && onPickAskOption != null) {
            ArtifactQuickPickBar(
                call = target.linkedCall,
                onPick = { optionId -> onPickAskOption(core, target.linkedCall.id, optionId) },
            )
        }
        AnimatedVisibility(visible = sentBanner != null, enter = fadeIn(), exit = fadeOut()) {
            sentBanner?.let { banner ->
                SentConfirmationPill(
                    label = banner.label,
                    onOpenChat = onOpenChat?.let { open -> { open(core, banner.agentId) } },
                )
            }
        }
        val canSend = isOpen && (draft.text.isNotBlank() || draft.attachments.isNotEmpty())
        DraftReplyComposer(
            draft = draft,
            focus = focus,
            hint = target.hint,
            canSend = canSend,
            onSend = onSend,
            onProblem = onProblem,
            problem = problem ?: if (!isOpen) NOT_CONNECTED else null,
            busy = sending,
            enabled = isOpen,
            floating = false,
            topStrip = { ArtifactContextChip(hasLinkedCall = target.linkedCall != null) },
            modifier = Modifier.padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s2),
        )
    }
}

@Composable
private fun SentConfirmationPill(
    label: String,
    onOpenChat: (() -> Unit)?,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(start = SikemuxSpace.s2h, end = SikemuxSpace.s2h, top = SikemuxSpace.s2)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .then(
                    if (onOpenChat != null) {
                        Modifier.clickable(role = Role.Button, onClick = onOpenChat)
                    } else {
                        Modifier
                    },
                ).padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s1h),
    ) {
        Icon(
            imageVector = PhoneIcons.Check,
            contentDescription = null,
            tint = palette.live,
            modifier = Modifier.size(14.dp),
        )
        Text(
            text = label,
            style = SikemuxTheme.typography.ui(13f, FontWeight.Medium),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (onOpenChat != null) {
            Text(
                text = "Open chat",
                style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium),
                color = palette.accent,
            )
        }
    }
}

private data class ArtifactSendOutcome(
    val attachments: List<Attachment>,
    val problem: String?,
)

private suspend fun sendArtifactReply(
    connection: uniffi.sikemux_mobile.ConnectionInterface,
    item: ArtifactItem,
    target: ArtifactReplyTarget,
    trimmed: String,
    heldAttachments: List<Attachment>,
): ArtifactSendOutcome {
    val uploaded = uploadAttachments(connection, target.agentId, heldAttachments, onUpdate = {})
    val paths = uploaded.paths ?: return ArtifactSendOutcome(uploaded.attachments, uploaded.problem)
    return try {
        connection.call(
            PhoneCall.PromptChat,
            PromptChatParams(
                agentId = target.agentId,
                text = trimmed,
                paths = paths.ifEmpty { null },
                context = buildContexts(item, target.linkedCall),
            ),
        )
        ArtifactSendOutcome(emptyList(), null)
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (error: Exception) {
        ArtifactSendOutcome(uploaded.attachments, problemOf(error))
    }
}

private fun resolveTarget(
    view: DeviceView?,
    isOpen: Boolean,
    desk: String?,
    item: ArtifactItem,
): ArtifactReplyTarget? {
    val linked =
        view?.calls?.firstOrNull { call ->
            call.state == CallState.OPEN &&
                call.kind != CallKind.LOOK &&
                linkedPageIds(call).contains(item.id)
        }
    if (linked != null) {
        return ArtifactReplyTarget(
            agentId = linked.asker.agentId,
            name = linked.asker.name,
            linkedCall = linked,
        )
    }
    val ownerId = desk?.takeIf { it.isNotBlank() } ?: item.agentId?.takeIf { it.isNotBlank() } ?: return null
    val openChat = view?.chats?.firstOrNull { it.agentId == ownerId }
    if (isOpen && view != null && openChat == null) return null
    val name = openChat?.name?.takeIf { it.isNotBlank() } ?: item.agent.orEmpty()
    return ArtifactReplyTarget(agentId = ownerId, name = name, linkedCall = null)
}

private fun linkedPageIds(call: PersonCall): Set<String> =
    buildSet {
        call.page?.id?.takeIf { it.isNotBlank() }?.let(::add)
        call.morePages?.forEach { page -> page.id.takeIf { it.isNotBlank() }?.let(::add) }
    }

private fun buildContexts(
    item: ArtifactItem,
    linkedCall: PersonCall?,
): List<ChatContext> =
    buildList {
        val title = item.title
        add(
            ChatContext(
                uri = "$ARTIFACT_URI${item.id}",
                title = title,
                text = "Written over the artifact \"$title\" (page id ${item.id}).",
            ),
        )
        if (linkedCall != null) add(callContext(linkedCall))
    }

private fun callContext(call: PersonCall): ChatContext {
    val raw =
        (call.title ?: call.headline ?: call.question)
            .replace('\r', ' ')
            .replace('\n', ' ')
            .trim()
            .ifEmpty { "Call" }
    val title = if (raw.length > CALL_TITLE_MAX) "${raw.take(CALL_TITLE_MAX).trimEnd()}…" else raw
    val text =
        "$title\nOn your call ${call.id} \"$title\", which stays open."
            .replace("</context", "&lt;/context")
    return ChatContext(uri = "$CALL_URI${call.id}", title = title, text = text)
}

package com.nodelike.sikemux.chat.composer

import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.QueuedMessage
import com.nodelike.sikemux.core.SentContext

// What the outbox reads of the chat as the host shows it.
data class OutboxChat(
    val shown: Set<String>,
    val queued: List<QueuedMessage>,
    val running: Boolean,
) {
    companion object {
        fun of(view: ChatView) =
            OutboxChat(view.rows.mapNotNull { it.promptId }.toSet(), view.head.queued, view.head.running)
    }
}

data class Unsent(
    val state: Upload,
    val problem: String?,
)

internal enum class Going { Sending, Failed, Sent }

// `waiting` was sent before the chat was attached and goes out once it is. `kept` is written down until the host
// shows it, so a kill mid-upload never loses it.
internal data class Outgoing(
    val messageId: String,
    val text: String,
    val files: List<Attachment>,
    val named: Named,
    val at: Long,
    val state: Going = Going.Sending,
    val problem: String? = null,
    val waiting: Boolean = false,
    val kept: Boolean = false,
    val steers: Boolean = false,
) {
    val ready: Boolean get() = state == Going.Sending && !waiting
}

// A message sent behind the running turn, shown queued until the host's own queue holds it.
internal data class Holding(
    val message: QueuedMessage,
    val taken: Boolean = false,
)

internal fun Outgoing.ownRow(): ChatMessage {
    val context = named.context.map { SentContext(it.uri, it.title) }
    return ChatMessage(
        id = messageId,
        role = ChatRole.USER,
        promptId = messageId,
        parts =
            if (text.isBlank()) {
                emptyList()
            } else {
                listOf(
                    ChatPart.Text("$messageId/text", text),
                )
            },
        attachments = files.map { it.shownPath } + named.paths,
        context = context.ifEmpty { null },
        sentAt = at,
    )
}

class ComposerProblem(
    message: String,
) : Exception(message)

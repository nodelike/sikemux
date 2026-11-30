package com.nodelike.sikemux.chat.composer

import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.PromptChatParams
import com.nodelike.sikemux.core.QueuedMessageParams
import com.nodelike.sikemux.core.QueuedParams
import com.nodelike.sikemux.core.call
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface
import java.io.File

// What the outbox sends a chat's messages and files through.
interface OutboxLink {
    val isOpen: Boolean

    // Answers where the host keeps the file.
    suspend fun put(file: Attachment): String

    suspend fun prompt(
        messageId: String,
        text: String,
        paths: List<String>,
        context: List<ChatContext>,
    )

    // Puts `message` and the host's queued `ids` into the running turn, as one.
    suspend fun steer(
        ids: List<String>,
        message: QueuedMessageParams,
    )
}

// One chat's messages over one connection; two are equal while they use the same connection.
data class ConnectionLink(
    val connection: ConnectionInterface,
    val agentId: String,
) : OutboxLink {
    override val isOpen: Boolean get() = connection.isOpen()

    override suspend fun put(file: Attachment): String {
        val bytes = withContext(Dispatchers.IO) { File(file.uri).readBytes() }
        return connection.attachFile(agentId, file.name, file.mime, bytes)
    }

    // A message that names agents, chats or issues goes as a call, since the phone's own request carries none.
    override suspend fun prompt(
        messageId: String,
        text: String,
        paths: List<String>,
        context: List<ChatContext>,
    ) {
        if (context.isEmpty()) {
            connection.prompt(agentId, messageId, text, paths)
        } else {
            connection.call(PhoneCall.PromptChat, PromptChatParams(agentId, messageId, text, paths, context))
        }
    }

    override suspend fun steer(
        ids: List<String>,
        message: QueuedMessageParams,
    ) {
        connection.call(PhoneCall.SteerQueued, QueuedParams(agentId, ids, message))
    }
}

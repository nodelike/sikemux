package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.haptics.HapticEngine
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

// What the send button does: `/side` opens a side chat, a command the session lacks is refused, anything else is sent.
@Stable
internal class ComposerSender(
    private val session: ComposerSession,
    private val focus: ComposerFocus,
    private val scope: CoroutineScope,
    private val haptics: HapticEngine,
) {
    lateinit var chat: ComposerChat
    var onSent: () -> Unit = {}
    var onStashed: (String) -> Unit = {}

    private val draft get() = session.draft

    val sendable: Boolean
        get() = draft.text.isNotBlank() || draft.attachments.isNotEmpty() || draft.chips.isNotEmpty()

    fun send() {
        val message = draft.text.trim()
        if (!sendable || draft.uploading) return
        val aside = SlashCommands.side(message)
        val refused = refusal(message, aside)
        if (refused != null) {
            session.notice = refused
            haptics.errorReject()
            return
        }
        haptics.sendMessage()
        if (aside != null) {
            scope.launch { if (session.startSideChat(aside)) sent() }
        } else if (session.send(message, chat.steers)) {
            sent()
        }
    }

    private fun refusal(
        message: String,
        aside: String?,
    ): String? {
        val commands = session.head?.commands.orEmpty()
        val unknown = if (aside == null) SlashCommands.unknownCommand(message, commands) else null
        return when {
            unknown != null -> "/$unknown is not available in this session"
            aside != null && chat.offline -> "Waiting for ${chat.hostName} to reconnect"
            else -> null
        }
    }

    private fun sent() {
        draft.write("")
        onSent()
    }

    fun stashPrompt() {
        scope.launch {
            try {
                val id = session.stashPrompt()
                haptics.askApprove()
                focus.clear()
                onStashed(id)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                haptics.errorReject()
                session.notice = "Could not stash the prompt: ${problemOf(error)}"
            }
        }
    }
}

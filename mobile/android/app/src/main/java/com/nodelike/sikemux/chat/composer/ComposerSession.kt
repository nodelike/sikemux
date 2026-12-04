package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.core.AgentParams
import com.nodelike.sikemux.core.AttachStashParams
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatHead
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.ExpiredCache
import com.nodelike.sikemux.core.HandOffParams
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.KeepHistoryParams
import com.nodelike.sikemux.core.PermissionAsk
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.QueuedParams
import com.nodelike.sikemux.core.SideChatParams
import com.nodelike.sikemux.core.StashItemParams
import com.nodelike.sikemux.core.StashPromptParams
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.problemOf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import uniffi.sikemux_mobile.ConnectionInterface

@Immutable
data class ComposerChatState(
    val head: ChatHead,
    val attached: Boolean,
    val busy: Boolean,
)

@Stable
class ComposerSession(
    val core: String,
    val agentId: String,
    private val scope: CoroutineScope,
    val draft: ComposerDraft,
    val outbox: Outbox,
    private val connection: () -> ConnectionInterface?,
    private val state: State<ComposerChatState?>,
    private val onSideChat: (String) -> Unit,
) {
    var notice by mutableStateOf<String?>(null)
    var stoppingTurn by mutableStateOf(false)
        private set
    var answering by mutableStateOf(emptySet<String>())
        private set
    private var mode by mutableStateOf<PermissionMode?>(null)
    private var summarise by mutableStateOf<Boolean?>(null)
    private val chosen = mutableStateMapOf<String, String>()

    val head: ChatHead? get() = state.value?.head

    val permissions: List<PermissionAsk> get() = head?.permissions.orEmpty().filterNot { it.requestId in answering }

    val permissionMode: PermissionMode get() = mode ?: head?.permissionMode ?: PermissionMode.WORKSPACE_WRITE

    // The host's expired cache, with the person's latest choice to summarise it.
    val expiredCache: ExpiredCache?
        get() = head?.expiredCache?.let { cache -> summarise?.let { cache.copy(summarise = it) } ?: cache }

    fun showsStop(sendable: Boolean): Boolean = !sendable && head?.running == true

    // The picker as the person last set it here, before the host says so.
    fun picked(picker: ConfigPicker?): ConfigPicker? = picker?.let { it.copy(current = chosen[it.id] ?: it.current) }

    private val online: Boolean get() = connection()?.isOpen() == true && state.value?.attached == true

    // Shows the message at once, behind the running turn when there is one or into it when `steers`, and puts its files
    // on the host before sending it. Answers whether the composer can let it go.
    fun send(
        text: String,
        steers: Boolean = false,
    ): Boolean {
        if (draft.uploading) return false
        notice = null
        if (outbox.waiting || !online) {
            val message = draft.peekOut(text)
            outbox.deliver(message.text, message.files, waiting = true, named = message.named, steers = steers)
            draft.clearTaken()
            return true
        }
        val message = draft.takeOut(text)
        val running = head?.running == true
        if (state.value?.busy == true || outbox.sending) {
            queue(message, steers && running)
        } else {
            outbox.deliver(message.text, message.files, named = message.named, steers = steers)
        }
        return true
    }

    private fun queue(
        message: TakenOut,
        steers: Boolean,
    ) {
        scope.launch {
            try {
                outbox.queue(message.text, message.files, steers, message.named)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                draft.putBack(listOf(message.text), message.files)
                notice = "Could not send the message: ${problemOf(error)}"
            }
        }
    }

    // Adds what was picked for the next message, leaving out what the host would refuse, and puts it on the host at
    // once so the draft the Mac and other phones read holds it too.
    fun attach(
        picked: List<Attachment>,
        caret: Int? = null,
    ) {
        notice = draft.attach(picked, caret)
        uploadPending()
    }

    fun uploadPending() {
        val waiting = draft.attachments.filter { it.path == null && it.upload == null }
        val open = connection() ?: return
        if (waiting.isEmpty()) return
        scope.launch {
            try {
                outbox.put(ConnectionLink(open, agentId), waiting) { id, change -> draft.patch(id, change) }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                // Each file that did not go is marked failed with its reason.
            }
            draft.edited()
        }
    }

    fun removeAttachment(id: String) {
        draft.removeAttachment(id)
    }

    // Has the host put stash items in this chat's draft: files beside it, links and text as chips, notes in its words.
    fun attachStash(ids: List<String>) =
        ask("Could not add it from the stash") { open ->
            ids.forEach { open.call(PhoneCall.AttachStash, AttachStashParams(it, agentId)) }
        }

    // Stashes the whole draft as one prompt, its files put on the host first, and empties it. Answers the prompt's id.
    suspend fun stashPrompt(): String {
        val open = connection() ?: throw HostCallError.NotConnected(core)
        if (draft.attachments.any { it.path == null }) {
            draft.attachments =
                outbox.put(ConnectionLink(open, agentId), draft.attachments) { id, change -> draft.patch(id, change) }
            draft.edited()
        }
        if (!draft.saveNow()) throw ComposerProblem("the draft did not reach the host")
        val stashed = open.call(PhoneCall.StashPrompt, StashPromptParams(agentId))
        draft.clear()
        return stashed.id
    }

    // Puts a stashed prompt back in the draft and takes it out of the stash.
    suspend fun unstashPrompt(id: String) {
        val open = connection() ?: throw HostCallError.NotConnected(core)
        open.call(PhoneCall.AttachStash, AttachStashParams(id, agentId))
        open.call(PhoneCall.RemoveStash, StashItemParams(id))
    }

    // Puts waiting messages into the running turn now, as one, instead of after it.
    fun steer(ids: List<String>) {
        val onHost = outbox.onHostQueue(ids)
        if (onHost.isEmpty()) return
        ask("Could not steer") { it.call(PhoneCall.SteerQueued, QueuedParams(agentId, onHost)) }
    }

    fun dropQueued(id: String) {
        if (outbox.onHostQueue(listOf(id)).isEmpty()) return
        ask("Could not take it back") { it.call(PhoneCall.DropQueued, QueuedParams(agentId, listOf(id))) }
    }

    fun syncRunning(running: Boolean) {
        if (!running && stoppingTurn) stoppingTurn = false
    }

    // Stops the running turn. Messages waiting behind it go back to the composer rather than out.
    fun cancel() {
        val queued = head?.queued.orEmpty()
        if (queued.isNotEmpty()) {
            val texts = queued.map { it.text }.filter { it.isNotEmpty() }
            val files =
                queued.flatMap { it.paths }.distinct().mapNotNull { path ->
                    outbox.sentFiles[path]?.copy(path = path)
                }
            draft.putBack(texts, files)
            draft.edited()
        }
        notice = null
        if (head?.running == true) stoppingTurn = true
        ask("Could not stop the turn", undo = { stoppingTurn = false }) { it.cancel(agentId) }
    }

    // Answers a permission request with one of its options, or turns it down with none.
    fun answer(
        requestId: String,
        optionId: String?,
    ) {
        if (requestId in answering) return
        answering = answering + requestId
        notice = null
        scope.launch {
            val done = run("The answer did not reach the host") { it.answerPermission(agentId, requestId, optionId) }
            if (!done) answering = answering - requestId
        }
    }

    // `bypass` runs without asking; `workspace-write` asks first.
    fun setPermissionMode(next: PermissionMode) {
        if (head?.changingMode == true) return
        val before = mode
        mode = next
        notice = null
        ask("Could not change permissions", undo = { if (mode == next) mode = before }) {
            it.setPermissionMode(agentId, next.wire)
        }
    }

    // Shows the pick at once, and goes back to what the host runs on if it refuses it.
    fun setConfig(
        configId: String,
        value: String,
    ) {
        notice = null
        chosen[configId] = value
        ask("Could not change the setting", undo = { if (chosen[configId] == value) chosen.remove(configId) }) {
            it.setChatConfig(agentId, configId, value)
        }
    }

    // Asks the agent of a chat that has not started which models it offers, in case it was updated or signed in since.
    fun readModels() {
        if (head?.connection == ChatConnection.READY) return
        ask(null) { it.call(PhoneCall.ReadModels, AgentParams(agentId)) }
    }

    // Whether the chat is summarised before its next message, while its prompt cache has expired.
    fun setSummarise(on: Boolean) {
        notice = null
        summarise = on
        ask("Could not change the setting", undo = { if (summarise == on) summarise = null }) {
            it.call(PhoneCall.KeepHistory, KeepHistoryParams(agentId, keep = !on))
        }
    }

    // Hands the chat to another agent, which carries on with what it said.
    fun handOff(provider: String) =
        ask("Could not hand the chat over") { it.call(PhoneCall.HandOff, HandOffParams(agentId, provider)) }

    // Opens a side chat beside this one, sending `text` as its first message when there is any. Answers whether it did.
    suspend fun startSideChat(text: String): Boolean {
        var opened: String? = null
        val done =
            run("Could not open a side chat") {
                opened = it.call(PhoneCall.StartSideChat, SideChatParams(agentId, text.ifEmpty { null })).agentId
            }
        opened?.let(onSideChat)
        return done
    }

    private fun ask(
        failure: String?,
        undo: () -> Unit = {},
        work: suspend (ConnectionInterface) -> Unit,
    ) {
        scope.launch { if (!run(failure, work)) undo() }
    }

    private suspend fun run(
        failure: String?,
        work: suspend (ConnectionInterface) -> Unit,
    ): Boolean {
        val open = connection()
        return try {
            work(open ?: throw HostCallError.NotConnected(core))
            true
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (failure != null) notice = "$failure: ${problemOf(error)}"
            false
        }
    }
}

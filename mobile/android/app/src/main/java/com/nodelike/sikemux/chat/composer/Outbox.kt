package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.QueuedMessage
import com.nodelike.sikemux.core.QueuedMessageParams
import com.nodelike.sikemux.core.SentContext
import com.nodelike.sikemux.core.problemOf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.util.UUID

// What this phone sent that the host does not show yet, sent in order however long each one's files take.
@Stable
class Outbox(
    private val core: String,
    private val agentId: String,
    private val scope: CoroutineScope,
    private val store: OutboxStore,
    private val link: () -> OutboxLink?,
    private val chat: () -> OutboxChat,
    private val attached: () -> Boolean = { true },
    private val onPending: (Boolean) -> Unit = {},
) {
    private var entries by mutableStateOf(emptyList<Outgoing>())
    private var holding by mutableStateOf(emptyList<Holding>())

    // What this phone sent, by the path the host keeps it at.
    val sentFiles = mutableMapOf<String, Attachment>()

    private var epoch = 0
    private val line = Mutex()
    private var draining: Job? = null

    init {
        val saved = store.load(core, agentId)
        entries =
            saved.map {
                Outgoing(
                    messageId = it.messageId,
                    text = it.text,
                    files = it.files,
                    named = Named(it.paths, it.context),
                    at = it.at,
                    state = if (it.failed) Going.Failed else Going.Sending,
                    problem = if (it.failed) it.problem else null,
                    waiting = !it.failed,
                    kept = true,
                    steers = it.steers,
                )
            }
        saved.forEach { show(it.files) }
    }

    val sending: Boolean get() = entries.any { it.state != Going.Failed }

    val waiting: Boolean get() = entries.any { it.waiting }

    // By message id.
    val unsent: Map<String, Unsent>
        get() =
            entries.filter { it.state != Going.Sent }.associate {
                it.messageId to Unsent(if (it.state == Going.Failed) Upload.Failed else Upload.Sending, it.problem)
            }

    // Own messages the host does not show yet, as rows to draw after its own.
    val rows: List<ChatMessage> get() = entries.map { it.ownRow() }

    // Messages on their way into the host's queue that it does not hold yet.
    fun behind(queued: List<QueuedMessage>): List<QueuedMessage> = notQueued(holding, queued).map { it.message }

    // `view` with what this phone sent that the host does not show yet.
    fun over(view: ChatView): ChatView {
        val behind = behind(view.head.queued)
        if (entries.isEmpty() && behind.isEmpty()) return view
        return view.copy(
            head = view.head.copy(running = view.head.running || sending, queued = view.head.queued + behind),
            rows = view.rows + rows,
        )
    }

    fun clearAll() {
        epoch += 1
        entries = emptyList()
        holding = emptyList()
        store.save(core, agentId, emptyList())
        onPending(false)
    }

    fun deliver(
        text: String,
        files: List<Attachment>,
        waiting: Boolean = false,
        named: Named = Named(),
        steers: Boolean = false,
    ) {
        show(files)
        val keep = waiting || !steers
        val id = UUID.randomUUID().toString()
        entries = entries + Outgoing(id, text, files, named, now(), waiting = waiting, kept = keep, steers = steers)
        if (keep) persist()
        if (!waiting) drain()
    }

    fun retry(messageId: String) {
        val entry = entries.firstOrNull { it.messageId == messageId } ?: return
        if (entry.state != Going.Failed) return
        update(
            messageId,
        ) { it.copy(state = Going.Sending, problem = null, waiting = false, kept = it.kept || !it.steers) }
        persist()
        drain()
    }

    // Sends what was shown before the chat was attached, now that it is.
    fun pushWaiting() {
        if (releaseWaiting()) drain()
    }

    private fun releaseWaiting(): Boolean {
        if (!waiting) return false
        val landed = landed()
        entries = entries.filterNot { it.waiting && it.messageId in landed }.map { it.copy(waiting = false) }
        persist()
        return entries.any { it.ready }
    }

    fun failWaiting(problem: String) {
        if (!waiting) return
        entries =
            entries.map { if (it.waiting) it.copy(waiting = false, state = Going.Failed, problem = problem) else it }
        persist()
    }

    // Sends the message behind the running turn, or into it when it `steers`, showing it queued at once. Throws when it
    // did not go, once it is out of the queue.
    suspend fun queue(
        text: String,
        files: List<Attachment>,
        steers: Boolean,
        named: Named,
    ) {
        val id = UUID.randomUUID().toString()
        show(files)
        val shown = files.map { it.shownPath } + named.paths
        val context = named.context.map { SentContext(it.uri, it.title) }
        holding = holding + Holding(QueuedMessage(id, text, shown, context))
        val sentOn = link()
        val generation = epoch
        try {
            line.withLock { if (epoch == generation) sendQueued(sentOn, id, text, files, steers, named, generation) }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            holding = holding.filterNot { it.message.id == id }
            if (epoch != generation) return
            if (steers || sentOn?.isOpen == true) throw error
            entries = entries + Outgoing(id, text, files, named, now(), waiting = true, kept = true)
            persist()
            if (reconnected(sentOn)) pushWaiting()
            return
        }
        if (epoch != generation) return
        val held = holding.firstOrNull { it.message.id == id } ?: return
        holding =
            if (steers || notQueued(listOf(held), chat().queued).isEmpty()) {
                holding.filterNot { it.message.id == id }
            } else {
                holding.map { if (it.message.id == id) it.copy(taken = true) else it }
            }
    }

    private suspend fun sendQueued(
        sentOn: OutboxLink?,
        id: String,
        text: String,
        files: List<Attachment>,
        steers: Boolean,
        named: Named,
        generation: Int,
    ) {
        val open = sentOn?.takeIf { it.isOpen } ?: throw HostCallError.NotConnected()
        val sent = put(open, files) { _, _ -> }
        if (epoch != generation) return
        val paths = Uploads.paths(sent) + named.paths
        if (steers) {
            open.steer(onHostQueue(chat().queued.map { it.id }), QueuedMessageParams(text, paths, named.context))
        } else {
            open.prompt(id, text, paths, named.context)
        }
    }

    // Lets go of queued messages the host has taken, now that its own queue or turn says where they went.
    fun dropTaken() {
        if (holding.any { it.taken }) holding = holding.filterNot { it.taken }
    }

    // Of `ids`, the ones in the host's queue rather than still on their way to it.
    fun onHostQueue(ids: List<String>): List<String> {
        val onTheirWay = notQueued(holding, chat().queued).map { it.message.id }.toSet()
        return ids.filterNot { it in onTheirWay }
    }

    // The host shows a message as the row that carries its id; one that met a running turn waits in the host's queue
    // under it instead. Once a turn has ended, nothing the host took is still to come.
    fun settle(turnEnded: Boolean = false) {
        if (entries.isEmpty()) return
        val landed = landed()
        val kept = entries.filterNot { it.messageId in landed || (turnEnded && it.state == Going.Sent) }
        if (kept.size == entries.size) return
        val hadKept = entries.any { it.waiting || it.kept }
        entries = kept
        if (hadKept) persist() else onPending(waiting || sending)
    }

    // Puts each of `files` the host does not have yet on it, answering them all with their paths or throwing why one
    // did not get there.
    suspend fun put(
        to: OutboxLink?,
        files: List<Attachment>,
        mark: (String, (Attachment) -> Attachment) -> Unit,
    ): List<Attachment> {
        val uploaded =
            Uploads.each(files, { file ->
                val open = to?.takeIf { it.isOpen } ?: throw HostCallError.NotConnected()
                open.put(file).also { sentFiles[it] = file }
            }, mark)
        return uploaded.sent ?: throw ComposerProblem(uploaded.problem ?: "a file did not reach the host")
    }

    // Waits for the messages being sent now to reach the host or fail.
    suspend fun sent() {
        draining?.join()
    }

    private fun drain() {
        if (draining?.isActive == true) return
        val generation = epoch
        draining =
            scope.launch {
                line.withLock {
                    var next = entries.firstOrNull { it.ready }
                    while (next != null && epoch == generation) {
                        send(next, generation)
                        next = entries.firstOrNull { it.ready }
                    }
                }
            }
    }

    private suspend fun send(
        entry: Outgoing,
        generation: Int,
    ) {
        val id = entry.messageId
        if (!entry.steers && id in landed()) {
            entries = entries.filterNot { it.messageId == id }
            persist()
            return
        }
        val sentOn = link()
        try {
            val open = sentOn?.takeIf { it.isOpen } ?: throw HostCallError.NotConnected()
            val files = entries.firstOrNull { it.messageId == id }?.files ?: entry.files
            val sent =
                put(open, files) { fileId, change ->
                    update(
                        id,
                    ) { going -> going.copy(files = going.files.map { if (it.id == fileId) change(it) else it }) }
                }
            if (epoch != generation) return
            val paths = Uploads.paths(sent) + entry.named.paths
            if (entry.steers && chat().running) {
                update(id) { it.copy(kept = false) }
                persist()
                open.steer(
                    onHostQueue(chat().queued.map { it.id }),
                    QueuedMessageParams(entry.text, paths, entry.named.context),
                )
                if (epoch == generation) entries = entries.filterNot { it.messageId == id }
            } else {
                open.prompt(id, entry.text, paths, entry.named.context)
                if (epoch != generation) return
                update(id) { it.copy(state = Going.Sent, kept = false) }
                settle()
            }
            persist()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (epoch == generation) failed(entry, sentOn, error)
        }
    }

    private fun failed(
        entry: Outgoing,
        sentOn: OutboxLink?,
        error: Exception,
    ) {
        if (!entry.steers && (sentOn?.isOpen != true || isOfflineTransportError(error))) {
            entries =
                entries.map {
                    val held = it.state == Going.Sending && !it.steers
                    if (held) it.copy(waiting = true, kept = true, problem = null) else it
                }
            persist()
            if (reconnected(sentOn)) releaseWaiting()
            return
        }
        update(entry.messageId) {
            it.copy(state = Going.Failed, problem = problemOf(error), kept = it.kept || !entry.steers)
        }
        persist()
    }

    private fun isOfflineTransportError(error: Exception): Boolean =
        error is HostCallError.NotConnected ||
            error is HostCallError.Transport ||
            error is HostCallError.TimedOut ||
            error is uniffi.sikemux_mobile.MobileException.Connection ||
            error is java.io.IOException

    private fun reconnected(before: OutboxLink?): Boolean {
        val current = link() ?: return false
        return current != before && current.isOpen && attached()
    }

    private fun landed(): Set<String> {
        val chat = chat()
        return chat.shown + chat.queued.map { it.id }
    }

    private fun persist() {
        val saved =
            entries.filter { (it.waiting || it.kept) && it.state != Going.Sent }.map {
                val failed = it.state == Going.Failed
                SavedMessage(
                    it.messageId,
                    it.text,
                    it.files,
                    it.named.paths,
                    it.named.context,
                    it.at,
                    it.steers,
                    failed,
                    if (failed) it.problem else null,
                )
            }
        store.save(core, agentId, saved)
        onPending(waiting || sending)
    }

    private fun update(
        messageId: String,
        change: (Outgoing) -> Outgoing,
    ) {
        entries = entries.map { if (it.messageId == messageId) change(it) else it }
    }

    private fun show(files: List<Attachment>) {
        files.forEach { sentFiles[it.shownPath] = it }
    }
}

private fun notQueued(
    holding: List<Holding>,
    host: List<QueuedMessage>,
): List<Holding> {
    if (holding.isEmpty()) return emptyList()
    val queued = host.map { it.id }.toSet()
    return holding.filterNot { it.message.id in queued }
}

private fun now() = System.currentTimeMillis()

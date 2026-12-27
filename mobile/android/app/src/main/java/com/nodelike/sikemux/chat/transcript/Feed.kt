package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.ChatChange
import com.nodelike.sikemux.core.ChatDelivery
import com.nodelike.sikemux.core.ChatPage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.ToolDetail
import com.nodelike.sikemux.core.ToolDetailParams
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.call
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.builtins.ListSerializer
import uniffi.sikemux_mobile.ChatMark
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.MobileException

enum class EarlierState { Idle, Loading, Failed }

class Feed(
    private val store: KeptChatStore,
    private val scope: CoroutineScope,
    private val mainDispatcher: CoroutineDispatcher = Dispatchers.Main.immediate,
    private val defaultDispatcher: CoroutineDispatcher = Dispatchers.Default,
    private val coalesceMs: Long = FRAME_MS,
) {
    var chat: ChatRows = ChatRows.empty
        private set

    var mark: ChatMark? = null
        private set

    var earlier: EarlierState = EarlierState.Idle
        private set

    var touched: Touched = Touched()
        private set

    var onApplied: (ChatRows) -> Unit = {}
    var onEmit: () -> Unit = {}
    var onFellBehind: (Boolean) -> Unit = {}

    private var taken: ULong? = null
    private val pending = ArrayList<ChatChange>()
    private var frameJob: Job? = null
    private var paging: Deferred<Boolean>? = null
    private var generation = 0
    private val details = LinkedHashMap<String, Deferred<ToolDetail>>()
    private var keptChat: ChatRows? = null

    suspend fun restore(): Boolean {
        val kept = store.load() ?: return false
        if (mark != null) return false
        chat = kept.chat
        keptChat = kept.chat
        mark = ChatMark(feed = kept.feed, seq = kept.seq.toULong())
        taken = kept.seq.toULong()
        touched = touched.copy(all = true)
        return true
    }

    fun keep() {
        val currentMark = mark ?: return
        if (chat === keptChat) return
        keptChat = chat
        store.save(KeptChatRecord(chat = chat, feed = currentMark.feed, seq = currentMark.seq.toLong()))
    }

    fun forget() {
        mark = null
        taken = null
    }

    fun cut() {
        generation += 1
        if (earlier == EarlierState.Loading) earlier = EarlierState.Idle
        paging?.cancel()
        paging = null
    }

    fun close() {
        frameJob?.cancel()
        frameJob = null
        cut()
        pending.clear()
        details.values.forEach { it.cancel() }
        details.clear()
        keptChat = null
        onApplied = {}
        onEmit = {}
        onFellBehind = {}
    }

    fun takeTouched(): Touched {
        val current = touched
        touched = Touched()
        return current
    }

    fun apply(edit: (ChatRows) -> Pair<ChatRows, Touched>) {
        val before = chat
        val (next, delta) = edit(chat)
        chat = next
        touched = touched.merge(delta)
        onApplied(before)
    }

    fun open(
        view: ChatView,
        nextMark: ChatMark,
    ) = open(ChatRows.fromView(view), nextMark)

    fun open(
        rows: ChatRows,
        nextMark: ChatMark,
    ) {
        pending.clear()
        frameJob?.cancel()
        frameJob = null
        apply { rows to Touched(all = true, head = true) }
        attachMark(nextMark)
    }

    fun resume(
        changes: List<ChatChange>,
        nextMark: ChatMark,
    ) {
        apply { rows -> rows.apply(changes) }
        attachMark(nextMark)
    }

    fun applyResumed(
        nextRows: ChatRows,
        delta: Touched,
        nextMark: ChatMark,
    ) {
        apply { nextRows to delta }
        attachMark(nextMark)
    }

    fun take(deliveries: List<ChatDelivery>) {
        if (deliveries.isEmpty()) return
        for (delivery in deliveries) {
            val currentTaken = taken
            if (currentTaken != null && delivery.seq <= currentTaken) continue
            if (delivery.decodeFailed) {
                onFellBehind(true)
                return
            }
            val changes =
                delivery.decodedChanges ?: try {
                    WireJson.decodeFromString(changesSerializer, delivery.changesJson)
                } catch (_: Exception) {
                    onFellBehind(true)
                    return
                }
            if (currentTaken != null && delivery.seq != currentTaken + 1uL && !follows(changes, currentTaken)) {
                onFellBehind(false)
                return
            }
            pending.addAll(changes)
            taken = delivery.seq
        }
        scheduleFlush()
    }

    fun applyPending() {
        frameJob?.cancel()
        frameJob = null
        val currentMark = mark
        val currentTaken = taken
        val advanced = currentMark != null && currentTaken != null && currentTaken != currentMark.seq
        if (pending.isEmpty() && !advanced) return
        val batch = pending.toList()
        pending.clear()
        if (batch.isNotEmpty()) {
            apply { rows -> rows.apply(batch) }
        }
        if (currentMark != null && currentTaken != null) {
            mark = currentMark.copy(seq = currentTaken)
        }
        onEmit()
    }

    suspend fun pageBack(
        connection: ConnectionInterface?,
        agentId: String,
    ): Boolean {
        paging?.let { return it.await() }
        val before = chat.olderBefore ?: return false
        val feedId = mark?.feed ?: return false
        if (connection == null) return false
        earlier = EarlierState.Loading
        onEmit()
        val expectedGen = generation
        val task =
            scope.async(mainDispatcher) {
                try {
                    val raw =
                        withContext(defaultDispatcher) {
                            connection.chatHistory(
                                agentId = agentId,
                                feed = feedId,
                                before = before.toULong(),
                                turns = PAGE_TURNS,
                            )
                        }
                    val page =
                        withContext(defaultDispatcher) {
                            WireJson.decodeFromString<ChatPage>(raw)
                        }
                    if (expectedGen != generation) return@async false
                    val nextOlder = page.olderBefore?.takeIf { it < before }
                    val beforeCount = chat.messages.size
                    chat = chat.addPage(page.copy(olderBefore = nextOlder))
                    touched = touched.copy(all = true)
                    earlier = EarlierState.Idle
                    chat.messages.size > beforeCount || nextOlder != null
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: MobileException.Refused) {
                    if (expectedGen != generation) return@async false
                    chat = chat.copy(olderBefore = null)
                    earlier = EarlierState.Idle
                    false
                } catch (_: HostCallError.Refused) {
                    if (expectedGen != generation) return@async false
                    chat = chat.copy(olderBefore = null)
                    earlier = EarlierState.Idle
                    false
                } catch (_: Exception) {
                    if (expectedGen != generation) return@async false
                    earlier = EarlierState.Failed
                    false
                }
            }
        paging = task
        val came = task.await()
        if (paging === task) paging = null
        onEmit()
        return came
    }

    suspend fun toolDetail(
        connection: ConnectionInterface?,
        agentId: String,
        toolCallId: String,
        done: Boolean,
    ): ToolDetail {
        details[toolCallId]?.let { return it.await() }
        val reading =
            scope.async(defaultDispatcher) {
                if (connection == null || !connection.isOpen()) {
                    throw HostCallError.NotConnected()
                }
                connection.call(PhoneCall.ChatToolDetail, ToolDetailParams(agentId = agentId, toolCallId = toolCallId))
            }
        if (!done) return reading.await()
        details[toolCallId] = reading
        while (details.size > KEPT_DETAILS) {
            val oldest = details.keys.firstOrNull() ?: break
            details.remove(oldest)
        }
        return try {
            reading.await()
        } catch (error: Exception) {
            details.remove(toolCallId)
            throw error
        }
    }

    private fun attachMark(nextMark: ChatMark) {
        mark = nextMark
        taken = nextMark.seq
    }

    private fun scheduleFlush() {
        if (coalesceMs <= 0L) {
            applyPending()
            return
        }
        if (frameJob != null) return
        val delayMs = if (drawingIsLong()) coalesceMs * 2L else coalesceMs
        frameJob =
            scope.launch(mainDispatcher) {
                delay(delayMs)
                applyPending()
            }
    }

    private fun drawingIsLong(): Boolean {
        val last = chat.messages.lastOrNull() ?: return false
        var length = 0
        for (part in last.parts) {
            if (part is ChatPart.Text) length += part.text.length
            if (length > LONG_ROW_CHARS) return true
        }
        return false
    }

    companion object {
        private const val PAGE_TURNS: UInt = 20u
        private const val KEPT_DETAILS = 40
        private const val LONG_ROW_CHARS = 4_000
        private const val FRAME_MS = 8L
        private val changesSerializer = ListSerializer(ChatChange.serializer())

        fun follows(
            changes: List<ChatChange>,
            taken: ULong,
        ): Boolean {
            val head = changes.firstOrNull() as? ChatChange.Head ?: return false
            return head.follows?.toULong() == taken
        }
    }
}

package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.ChatChange
import com.nodelike.sikemux.core.ChatDelivery
import com.nodelike.sikemux.core.ChatInfo
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ChatState
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.HostWatch
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.ToolDetail
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerializationException
import kotlinx.serialization.builtins.ListSerializer
import uniffi.sikemux_mobile.ChatAttachment
import uniffi.sikemux_mobile.ChatMark
import uniffi.sikemux_mobile.ConnectionInterface
import java.io.Closeable

@Stable
class ChatSession(
    val core: String,
    val agentId: String,
    private val hub: Hub,
    keptStore: KeptChatStore,
    internal val fileCache: HostFiles?,
    private val scope: CoroutineScope,
    private val mainDispatcher: CoroutineDispatcher = Dispatchers.Main.immediate,
    internal val defaultDispatcher: CoroutineDispatcher = Dispatchers.Default,
    private val clockMs: () -> Long = System::currentTimeMillis,
) : Closeable {
    private val _state = MutableStateFlow(ChatSessionState(turnSinceMs = clockMs()))
    val state: StateFlow<ChatSessionState> = _state.asStateFlow()

    val feed =
        Feed(
            store = keptStore,
            scope = scope,
            mainDispatcher = mainDispatcher,
            defaultDispatcher = defaultDispatcher,
        )

    private var connection: ConnectionInterface? = null
    private var eventWatch: HostWatch? = null
    private var attachJob: Job? = null
    private var resyncJob: Job? = null
    private var restoringJob: Job? = null
    private var runToken = 0
    private var hostUp: Boolean? = null
    private var sawTurnBeginMs = clockMs()
    private var resyncAttempts = 0
    private var lastResyncAtMs = 0L

    init {
        feed.onApplied = ::onFeedApplied
        feed.onEmit = ::publishNow
        feed.onFellBehind = { resetMark -> resync(resetMark) }
        _state.value = _state.value.copy(restoringCache = true)
        restoringJob =
            scope.launch(mainDispatcher) {
                val restored = feed.restore()
                _state.value = _state.value.copy(restoringCache = false)
                if (restored) {
                    _state.value = _state.value.copy(attached = ChatAttached.Live)
                    publishNow()
                }
            }
    }

    fun hold(conn: ConnectionInterface?): Closeable {
        if (conn == null) return Closeable {}
        if (connection !== conn) {
            stopAttach()
            connection = conn
            startAttach()
        }
        return Closeable {
            if (connection === conn) {
                stopAttach()
                connection = null
            }
        }
    }

    fun hostSaw(info: ChatInfo?) {
        val up = info?.state == ChatState.READY
        val cameBack = hostUp == false && up
        hostUp = up
        if (cameBack && connection != null && _state.value.attached != ChatAttached.Attaching) {
            stopAttach()
            startAttach()
        }
    }

    fun retry() {
        resyncAttempts = 0
        lastResyncAtMs = 0L
        feed.forget()
        if (connection != null) {
            stopAttach()
            startAttach()
        }
    }

    fun keep() = feed.keep()

    override fun close() {
        restoringJob?.cancel()
        restoringJob = null
        stopAttach()
        feed.close()
        connection = null
    }

    fun loadEarlier() {
        scope.launch(mainDispatcher) { feed.pageBack(connection, agentId) }
    }

    suspend fun reach(rowId: String): Boolean {
        while (feed.chat.messages.none { it.id == rowId }) {
            if (!feed.pageBack(connection, agentId)) return false
        }
        return true
    }

    suspend fun toolDetail(
        toolCallId: String,
        done: Boolean,
    ): ToolDetail = feed.toolDetail(connection, agentId, toolCallId, done)

    fun openConnection(): ConnectionInterface {
        val conn = connection
        if (conn == null || !conn.isOpen() || _state.value.attached != ChatAttached.Live) {
            throw HostCallError.NotConnected(core)
        }
        return conn
    }

    internal fun currentConnection(): ConnectionInterface? = connection

    internal fun updateState(edit: (ChatSessionState) -> ChatSessionState) {
        _state.value = edit(_state.value)
    }

    internal fun launchMain(block: suspend CoroutineScope.() -> Unit) {
        scope.launch(mainDispatcher, block = block)
    }

    internal suspend fun <T> runHostAction(
        what: String,
        undo: (() -> Unit)? = null,
        request: suspend (ConnectionInterface) -> T,
    ): Boolean =
        try {
            val conn = connection?.takeIf { it.isOpen() } ?: throw HostCallError.NotConnected(core)
            request(conn)
            publishNow()
            true
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            undo?.invoke()
            Haptics.errorReject()
            updateState { it.copy(notice = "$what: ${problemOf(error)}") }
            publishNow()
            false
        }

    internal fun publishNow() {
        val chat = feed.chat
        val since = resolveTurnSinceMs(chat)
        updateState {
            it.copy(
                rows = chat,
                permissions = chat.head.permissions,
                hasEarlier = chat.olderBefore != null,
                earlier = feed.earlier,
                turnSinceMs = since,
                drawn = it.drawn + 1,
            )
        }
    }

    private fun startAttach() {
        val conn = connection ?: return
        runToken += 1
        val token = runToken
        if (feed.mark == null || _state.value.attached == ChatAttached.Missing) {
            updateState { it.copy(attached = ChatAttached.Attaching) }
        }
        updateState { it.copy(problem = null) }
        publishNow()
        val held = ArrayList<ChatDelivery>()
        var holding = true
        eventWatch =
            hub.onChatEvents(core) { deliveries ->
                if (token != runToken) return@onChatEvents
                val mine = deliveries.filter { it.agentId == agentId }
                if (mine.isEmpty()) return@onChatEvents
                if (holding) held.addAll(mine) else feed.take(mine)
            }
        attachJob =
            scope.launch(mainDispatcher) {
                restoringJob?.join()
                if (token != runToken) return@launch
                val mark = feed.mark
                val baseChat = feed.chat
                try {
                    val decoded =
                        withContext(defaultDispatcher) {
                            var attachment = conn.attachChat(agentId = agentId, since = mark)
                            if (attachment is ChatAttachment.Missing) {
                                conn.wakeChat(agentId = agentId)
                                attachment = conn.attachChat(agentId = agentId, since = mark)
                            }
                            decodeAttachment(attachment, baseChat)
                        }
                    if (token != runToken) return@launch
                    holding = false
                    applyOpened(decoded, held)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    if (token != runToken) return@launch
                    handleAttachFailure(conn, mark, error)
                }
            }
    }

    private fun handleAttachFailure(
        conn: ConnectionInterface,
        mark: ChatMark?,
        error: Exception,
    ) {
        if (connection !== conn || !conn.isOpen()) {
            if (feed.mark == null) updateState { it.copy(attached = ChatAttached.Attaching) }
            publishNow()
            return
        }
        if (error is SerializationException && mark != null && resyncAttempts == 0) {
            resync(resetMark = true)
            return
        }
        updateState { it.copy(problem = problemOf(error), attached = ChatAttached.Missing) }
        publishNow()
    }

    private fun stopAttach() {
        resyncJob?.cancel()
        resyncJob = null
        attachJob?.cancel()
        attachJob = null
        runToken += 1
        eventWatch?.close()
        eventWatch = null
        feed.applyPending()
        feed.cut()
        feed.keep()
        val conn = connection
        if (conn != null && conn.isOpen()) {
            scope.launch(defaultDispatcher) { runCatching { conn.detachChat(agentId) } }
        }
    }

    private fun resync(resetMark: Boolean) {
        val now = clockMs()
        if (now - lastResyncAtMs > RESYNC_WINDOW_MS) resyncAttempts = 0
        resyncAttempts += 1
        lastResyncAtMs = now
        if (resetMark) feed.forget()
        if (resyncAttempts > MAX_RESYNC_ATTEMPTS) {
            stopAttach()
            updateState {
                it.copy(problem = "Could not keep up with this chat's updates.", attached = ChatAttached.Missing)
            }
            publishNow()
            return
        }
        stopAttach()
        val waitMs =
            when (resyncAttempts) {
                1 -> 0L
                2 -> 1_000L
                else -> 3_000L
            }
        if (waitMs == 0L) {
            startAttach()
            return
        }
        resyncJob =
            scope.launch(mainDispatcher) {
                delay(waitMs)
                if (connection != null) startAttach()
            }
    }

    private sealed interface Opened {
        data class Live(val rows: ChatRows, val mark: ChatMark) : Opened

        data class Resumed(
            val baseChat: ChatRows,
            val changes: List<ChatChange>,
            val nextRows: ChatRows,
            val touched: Touched,
            val mark: ChatMark,
        ) : Opened

        data object Missing : Opened
    }

    private fun decodeAttachment(
        attachment: ChatAttachment,
        baseChat: ChatRows,
    ): Opened =
        when (attachment) {
            is ChatAttachment.Live -> {
                val rows = ChatRows.fromView(WireJson.decodeFromString<ChatView>(attachment.viewJson))
                rows.stretchIds
                rows.subagentCards
                Opened.Live(rows, attachment.mark)
            }
            is ChatAttachment.Resumed -> {
                val changes =
                    WireJson.decodeFromString(ListSerializer(ChatChange.serializer()), attachment.changesJson)
                val (nextRows, touched) = baseChat.apply(changes)
                nextRows.stretchIds
                nextRows.subagentCards
                Opened.Resumed(baseChat, changes, nextRows, touched, attachment.mark)
            }
            ChatAttachment.Missing -> Opened.Missing
        }

    private fun applyOpened(
        opened: Opened,
        held: List<ChatDelivery>,
    ) {
        when (opened) {
            is Opened.Live -> feed.open(opened.rows, opened.mark)
            is Opened.Resumed ->
                if (feed.chat === opened.baseChat) {
                    feed.applyResumed(opened.nextRows, opened.touched, opened.mark)
                } else {
                    feed.resume(opened.changes, opened.mark)
                }
            Opened.Missing -> {
                feed.apply { rows -> rows.withHead { it.copy(permissions = emptyList()) } to Touched(head = true) }
                updateState { it.copy(attached = ChatAttached.Missing) }
                publishNow()
                return
            }
        }
        hostUp = true
        updateState { it.copy(attached = ChatAttached.Live) }
        feed.take(held)
        feed.applyPending()
        publishNow()
    }

    private fun onFeedApplied(before: ChatRows) {
        val current = feed.chat
        if (!before.running && current.running) sawTurnBeginMs = clockMs()
        if (!current.running && _state.value.stoppingTurn) updateState { it.copy(stoppingTurn = false) }
    }

    private fun resolveTurnSinceMs(view: ChatRows): Long {
        view.head.turnOpening?.at?.let { return it }
        for (row in view.messages.asReversed()) {
            if (row.role == ChatRole.USER) return row.sentAt ?: sawTurnBeginMs
            row.opensTurn?.let { return it.at ?: sawTurnBeginMs }
        }
        return sawTurnBeginMs
    }

    companion object {
        private const val RESYNC_WINDOW_MS = 30_000L
        private const val MAX_RESYNC_ATTEMPTS = 3
    }
}

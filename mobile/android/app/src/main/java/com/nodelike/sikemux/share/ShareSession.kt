package com.nodelike.sikemux.share

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.chat.transcript.ChatRows
import com.nodelike.sikemux.chat.transcript.EarlierState
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.core.ChatAttachment
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ShareAsk
import com.nodelike.sikemux.core.ShareFrame
import com.nodelike.sikemux.core.ShareReply
import com.nodelike.sikemux.core.SharedChat
import com.nodelike.sikemux.core.SharedEvent
import com.nodelike.sikemux.core.ToolDetail
import com.nodelike.sikemux.core.WireJson
import kotlinx.coroutines.CompletableDeferred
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
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import java.io.Closeable
import java.time.Instant
import kotlin.math.min
import kotlin.math.pow
import kotlin.random.Random

enum class ShareStatus {
    Connecting,
    Live,
    Missing,
    Ended,
    NotFound,
    SignedOut,
    Unreadable,
}

@Immutable
data class ShareSessionState(
    val status: ShareStatus = ShareStatus.Connecting,
    val endedBecause: ShareEndReason? = null,
    val hostOnline: Boolean = false,
    val expiresAtMs: Long? = null,
    val chat: SharedChat? = null,
    val rows: ChatRows = ChatRows.empty,
    val hasEarlier: Boolean = false,
    val earlier: EarlierState = EarlierState.Idle,
    val drawn: Int = 0,
    val folds: Map<String, Boolean> = emptyMap(),
) {
    val provider: String get() = chat?.provider ?: "agent"

    val title: String
        get() {
            chat?.title?.takeIf { it.isNotBlank() }?.let { return it }
            rows.head.title?.takeIf { it.isNotBlank() }?.let { return it }
            val firstUser = rows.messages.firstOrNull { it.role == ChatRole.USER }
            val words =
                firstUser?.parts?.filterIsInstance<ChatPart.Text>()
                    ?.firstOrNull()?.text.orEmpty().trim().replace(ShareSession.WHITESPACE_REGEX, " ")
            if (words.isNotEmpty()) return if (words.length > 80) "${words.take(79)}…" else words
            return "$provider chat"
        }

    fun isFoldOpen(
        key: String,
        defaultOpen: Boolean,
    ): Boolean = folds[key] ?: defaultOpen
}

@Stable
class ShareSession(
    private val link: SharedChatLink,
    private val tokenProvider: suspend (fresh: Boolean) -> String?,
    private val scope: CoroutineScope,
    private val httpClient: OkHttpClient = OkHttpClient(),
    private val apiUrl: String = AppConfig.apiUrl,
    private val mainDispatcher: CoroutineDispatcher = Dispatchers.Main.immediate,
    private val defaultDispatcher: CoroutineDispatcher = Dispatchers.Default,
) : Closeable {
    private val _state = MutableStateFlow(ShareSessionState())
    val state: StateFlow<ShareSessionState> = _state.asStateFlow()

    private var socket: WebSocket? = null
    private var stopped = true
    private var failures = 0
    private var retryJob: Job? = null
    private var renewJob: Job? = null
    private var seq: Long? = null
    private var feedId: String? = null
    private var chatSeq: Long = 0L
    private var askedId: Long = 0L
    private val pendingAnswers = HashMap<Long, CompletableDeferred<ShareReply?>>()

    fun start() {
        if (!stopped) return
        stopped = false
        openSocket()
    }

    override fun close() {
        stopped = true
        retryJob?.cancel()
        retryJob = null
        renewJob?.cancel()
        renewJob = null
        socket?.close(1000, null)
        socket = null
        settleAllAnswers()
    }

    fun setFold(
        key: String,
        open: Boolean,
    ) {
        _state.value = _state.value.copy(folds = _state.value.folds + (key to open))
    }

    fun loadEarlier() {
        val currentFeed = feedId ?: return
        val before = _state.value.rows.olderBefore ?: return
        if (_state.value.earlier == EarlierState.Loading) return
        _state.value = _state.value.copy(earlier = EarlierState.Loading)
        scope.launch(mainDispatcher) {
            val reply = askHost(ShareAsk.Page(id = 0L, feed = currentFeed, before = before))
            if (feedId != currentFeed || _state.value.rows.olderBefore != before) return@launch
            val page = reply?.page
            if (page != null) {
                val updated = _state.value.rows.addPage(page)
                _state.value =
                    _state.value.copy(
                        rows = updated,
                        hasEarlier = feedId != null && updated.olderBefore != null,
                        earlier = EarlierState.Idle,
                        drawn = _state.value.drawn + 1,
                    )
            } else {
                _state.value = _state.value.copy(earlier = EarlierState.Failed)
            }
        }
    }

    suspend fun toolDetail(toolCallId: String): ToolDetail {
        val reply = askHost(ShareAsk.ToolDetail(id = 0L, toolCallId = toolCallId))
        return reply?.toolDetail ?: error("The sharer's host did not send this.")
    }

    private fun openSocket() {
        val wsUrl = buildWsUrl()
        val req = Request.Builder().url(wsUrl).build()
        val listener =
            object : WebSocketListener() {
                override fun onMessage(
                    webSocket: WebSocket,
                    text: String,
                ) {
                    scope.launch(mainDispatcher) {
                        if (socket !== webSocket) return@launch
                        val msg = decodeShareServerMessage(text) ?: return@launch
                        handleMessage(webSocket, msg)
                    }
                }

                override fun onClosed(
                    webSocket: WebSocket,
                    code: Int,
                    reason: String,
                ) {
                    scope.launch(mainDispatcher) {
                        if (socket !== webSocket) return@launch
                        socket = null
                        onSocketClosed(code)
                    }
                }

                override fun onFailure(
                    webSocket: WebSocket,
                    t: Throwable,
                    response: Response?,
                ) {
                    scope.launch(mainDispatcher) {
                        if (socket !== webSocket) return@launch
                        socket = null
                        onSocketClosed(response?.code ?: 1006)
                    }
                }
            }
        socket = httpClient.newWebSocket(req, listener)
    }

    private fun buildWsUrl(): String {
        val trimmed = apiUrl.trimEnd('/')
        val wsBase =
            when {
                trimmed.startsWith("https://") -> "wss://" + trimmed.removePrefix("https://")
                trimmed.startsWith("http://") -> "ws://" + trimmed.removePrefix("http://")
                else -> trimmed
            }
        return "$wsBase/v1/share"
    }

    private suspend fun handleMessage(
        ws: WebSocket,
        message: ShareServerMessage,
    ) {
        when (message) {
            is ShareServerMessage.Challenge -> {
                val token = runCatching { tokenProvider(false) }.getOrNull()
                ws.send(ShareClientEncoder.hello(token, link.id, link.viewerProof, seq))
            }
            is ShareServerMessage.Ready -> {
                failures = 0
                val ready = message.value
                val expiresMs = parseIsoMs(ready.expiresAt)
                _state.value = _state.value.copy(hostOnline = ready.hostOnline == true, expiresAtMs = expiresMs)
                parseIsoMs(ready.authExpiresAt)?.let { renewAuth(ws, it) }
            }
            is ShareServerMessage.Frames -> {
                for (frame in message.value.frames) {
                    val plain = withContext(defaultDispatcher) { link.open(frame.sealed) }
                    if (plain == null) {
                        finish(ShareStatus.Unreadable)
                        return
                    }
                    seq = frame.seq
                    applyFrame(plain)
                }
            }
            is ShareServerMessage.Answer -> {
                val plain = withContext(defaultDispatcher) { link.open(message.value.sealed) }
                if (plain == null) {
                    settleAllAnswers()
                    return
                }
                val reply = runCatching { WireJson.decodeFromString<ShareReply>(plain) }.getOrNull()
                if (reply == null) {
                    settleAllAnswers()
                    return
                }
                pendingAnswers.remove(reply.id)?.complete(if (reply.error == null) reply else null)
            }
            is ShareServerMessage.Host -> _state.value = _state.value.copy(hostOnline = message.value.online)
            is ShareServerMessage.Ended -> {
                _state.value = _state.value.copy(endedBecause = message.value.reason)
                finish(ShareStatus.Ended)
            }
            is ShareServerMessage.Ping -> ws.send(ShareClientEncoder.PONG)
            else -> Unit
        }
    }

    private suspend fun applyFrame(plain: String) {
        val frame =
            withContext(defaultDispatcher) {
                runCatching { WireJson.decodeFromString<ShareFrame>(plain) }.getOrNull()
            } ?: return
        when (frame) {
            is ShareFrame.Snapshot -> {
                val attachment = frame.attachment
                if (attachment is ChatAttachment.Live) {
                    val nextRows = ChatRows.fromView(attachment.view)
                    feedId = attachment.mark.feed
                    chatSeq = attachment.mark.seq
                    _state.value =
                        _state.value.copy(
                            chat = frame.chat,
                            rows = nextRows,
                            hasEarlier = nextRows.olderBefore != null,
                            earlier = EarlierState.Idle,
                            status = ShareStatus.Live,
                            drawn = _state.value.drawn + 1,
                        )
                } else {
                    feedId = null
                    val currentRows = _state.value.rows
                    val nextRows =
                        if (currentRows.messages.isEmpty()) {
                            ChatRows.empty
                        } else {
                            currentRows.withHead { it.copy(running = false) }
                        }
                    _state.value =
                        _state.value.copy(
                            chat = frame.chat,
                            rows = nextRows,
                            hasEarlier = false,
                            status = ShareStatus.Missing,
                            drawn = _state.value.drawn + 1,
                        )
                }
            }
            is ShareFrame.Event -> {
                val chatEvent = frame.event as? SharedEvent.Chat ?: return
                if (chatEvent.agentId != _state.value.chat?.agentId || chatEvent.seq <= chatSeq) return
                chatSeq = chatEvent.seq
                val (updated, _) = _state.value.rows.apply(chatEvent.changes)
                _state.value = _state.value.copy(rows = updated, drawn = _state.value.drawn + 1)
            }
            is ShareFrame.Unknown -> Unit
        }
    }

    private suspend fun askHost(question: ShareAsk): ShareReply? {
        val ws = socket ?: return null
        if (!_state.value.hostOnline) return null
        askedId += 1L
        val id = askedId
        val numbered =
            when (question) {
                is ShareAsk.Page -> question.copy(id = id)
                is ShareAsk.ToolDetail -> question.copy(id = id)
                is ShareAsk.File -> question.copy(id = id)
                is ShareAsk.Message -> question.copy(id = id)
                is ShareAsk.Unknown -> return null
            }
        val sealed =
            withContext(defaultDispatcher) {
                val json = WireJson.encodeToString(ShareAsk.serializer(), numbered)
                link.seal(json)
            } ?: return null
        val deferred = CompletableDeferred<ShareReply?>()
        pendingAnswers[id] = deferred
        ws.send(ShareClientEncoder.ask(sealed))
        val answer = withTimeoutOrNull(ANSWER_TIMEOUT_MS) { deferred.await() }
        pendingAnswers.remove(id)
        return answer
    }

    private fun renewAuth(
        ws: WebSocket,
        expiresAtMs: Long,
    ) {
        renewJob?.cancel()
        val waitMs = maxOf(0L, expiresAtMs - System.currentTimeMillis() - AUTH_RENEW_MARGIN_MS)
        renewJob =
            scope.launch(mainDispatcher) {
                delay(waitMs)
                if (socket !== ws || stopped) return@launch
                val token = runCatching { tokenProvider(true) }.getOrNull() ?: return@launch
                ws.send(ShareClientEncoder.auth(token))
            }
    }

    private fun onSocketClosed(code: Int) {
        renewJob?.cancel()
        settleAllAnswers()
        if (stopped) return
        when (code) {
            ShareCloseCode.NOT_FOUND -> return finish(ShareStatus.NotFound)
            ShareCloseCode.ENDED -> return finish(ShareStatus.Ended)
            ShareCloseCode.UNAUTHENTICATED -> return finish(ShareStatus.SignedOut)
        }
        _state.value = _state.value.copy(hostOnline = false)
        failures += 1
        val ceiling = min(60.0, 2.0.pow(failures - 1))
        var waitSec = ceiling / 2.0 + (ceiling / 2.0) * Random.nextDouble()
        if (code == ShareCloseCode.OVER_LIMIT) waitSec = maxOf(30.0, waitSec)
        retryJob?.cancel()
        retryJob =
            scope.launch(mainDispatcher) {
                delay((waitSec * 1_000.0).toLong())
                if (!stopped) openSocket()
            }
    }

    private fun finish(nextStatus: ShareStatus) {
        _state.value = _state.value.copy(status = nextStatus)
        close()
    }

    private fun settleAllAnswers() {
        val copy = pendingAnswers.values.toList()
        pendingAnswers.clear()
        copy.forEach { it.complete(null) }
    }

    private fun parseIsoMs(iso: String?): Long? =
        iso?.let { runCatching { Instant.parse(it).toEpochMilli() }.getOrNull() }

    companion object {
        private const val ANSWER_TIMEOUT_MS = 30_000L
        private const val AUTH_RENEW_MARGIN_MS = 15_000L
        internal val WHITESPACE_REGEX = Regex("""\s+""")
    }
}

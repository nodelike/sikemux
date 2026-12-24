package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.RevokeReason
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import kotlin.random.Random

class LiveAccount(
    private val config: AccountConfig,
    private val http: OkHttpClient,
    private val signer: DeviceSigner,
    private val secrets: SecretStore,
    private val token: suspend () -> String?,
    private val scope: CoroutineScope,
    private val listener: Listener,
    private val now: () -> Long = System::currentTimeMillis,
) {
    interface Listener {
        fun hostsChanged()

        fun stashChanged()

        fun deviceAdded(key: String)

        fun ready()

        /** A connection that had been ready dropped. */
        fun lost()

        fun gone(reason: RevokeReason)
    }

    private enum class Outcome { Reconnect, Stop }

    private var job: Job? = null
    private val wake = Channel<Unit>(Channel.CONFLATED)
    private var attempt = 0
    private var joined = false
    private var heartbeatMs = DEFAULT_LIVE_HEARTBEAT_MS
    private var byeAfterMs: Long? = null
    private var lastClose = 0

    @Volatile private var ended = false

    fun start() {
        if (job?.isActive == true || ended) return
        job = scope.launch { loop() }
    }

    fun stop() {
        job?.cancel()
        job = null
    }

    fun nudge() {
        wake.trySend(Unit)
    }

    private val cursorKey: String = config.secretKey(CURSOR)

    fun forget() {
        stop()
        secrets.write(cursorKey, null)
    }

    private suspend fun loop() {
        while (!ended) {
            byeAfterMs = null
            val outcome =
                try {
                    connect()
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (ignored: Exception) {
                    Outcome.Reconnect
                }
            if (outcome == Outcome.Stop) return
            if (joined) listener.lost()
            joined = false
            val wait =
                byeAfterMs?.let { it + Random.nextLong(0, BYE_JITTER_MS) }
                    ?: retryDelayMillis(attempt, Random.nextDouble()).let {
                        if (lastClose == CLOSE_OVER_LIMIT) maxOf(it, OVER_LIMIT_MS) else it
                    }
            attempt += 1
            withTimeoutOrNull(wait) { wake.receive() }
        }
    }

    private suspend fun connect(): Outcome {
        val signals = Channel<Signal>(Channel.UNLIMITED)
        val socket =
            http.newWebSocket(
                Request.Builder().url(config.liveUrl).build(),
                SignalListener(signals),
            )
        try {
            return listen(socket, signals)
        } finally {
            http.runOffCallingThread { socket.cancel() }
        }
    }

    private suspend fun listen(
        socket: WebSocket,
        signals: Channel<Signal>,
    ): Outcome {
        while (true) {
            val signal = withTimeoutOrNull(heartbeatMs * 2) { signals.receive() } ?: return Outcome.Reconnect
            when (signal) {
                is Signal.Closed -> return closed(signal.code)
                is Signal.Message -> if (handle(socket, parseLiveServerMessage(signal.text))) return Outcome.Stop
            }
        }
    }

    private fun closed(code: Int): Outcome {
        lastClose = code
        return when (code) {
            CLOSE_REVOKED -> {
                end(RevokeReason.REMOVED)
                Outcome.Stop
            }
            CLOSE_REPLACED -> Outcome.Stop
            else -> Outcome.Reconnect
        }
    }

    private suspend fun handle(
        socket: WebSocket,
        message: LiveServerMessage,
    ): Boolean {
        when (message) {
            is LiveServerMessage.Challenge ->
                socket.send(liveHello(signer.key, signer.signLive(message.value.nonce), token(), config.appVersion))
            is LiveServerMessage.Ready -> {
                attempt = 0
                heartbeatMs = message.value.heartbeatMs
                joined = true
                listener.ready()
            }
            is LiveServerMessage.Events -> return read(socket, message.value.events)
            is LiveServerMessage.Reset -> {
                listener.hostsChanged()
                listener.stashChanged()
            }
            is LiveServerMessage.Ping -> socket.send(LIVE_PONG)
            is LiveServerMessage.Bye -> byeAfterMs = message.value.reconnectAfterMs
            is LiveServerMessage.Revoked -> {
                end(message.value.reason)
                return true
            }
            is LiveServerMessage.Pushed, is LiveServerMessage.Presence, LiveServerMessage.Unknown -> Unit
        }
        return false
    }

    private fun read(
        socket: WebSocket,
        events: List<AccountEvent>,
    ): Boolean {
        val mark = secrets.read(cursorKey)?.toLongOrNull() ?: 0L
        val news = readLiveEvents(events, mark, signer.key, now())
        if (news.mark > mark) secrets.write(cursorKey, news.mark.toString())
        events.maxOfOrNull { it.id }?.takeIf { it > 0 }?.let { socket.send(liveAck(it)) }
        if (news.hostsChanged) listener.hostsChanged()
        if (news.stashChanged) listener.stashChanged()
        news.added.forEach(listener::deviceAdded)
        val gone = news.gone ?: return false
        end(gone)
        return true
    }

    private fun end(reason: RevokeReason) {
        if (ended) return
        ended = true
        listener.gone(reason)
    }

    private companion object {
        const val CURSOR = "sikemux.account-event"
        const val CLOSE_REVOKED = 4403
        const val CLOSE_REPLACED = 4409
        const val CLOSE_OVER_LIMIT = 4429
        const val BYE_JITTER_MS = 1_000L
        const val OVER_LIMIT_MS = 30_000L
    }
}

private sealed interface Signal {
    data class Message(
        val text: String,
    ) : Signal

    data class Closed(
        val code: Int,
    ) : Signal
}

private class SignalListener(
    private val signals: Channel<Signal>,
) : WebSocketListener() {
    override fun onMessage(
        webSocket: WebSocket,
        text: String,
    ) {
        signals.trySend(Signal.Message(text))
    }

    override fun onClosing(
        webSocket: WebSocket,
        code: Int,
        reason: String,
    ) {
        webSocket.close(code, null)
        signals.trySend(Signal.Closed(code))
    }

    override fun onFailure(
        webSocket: WebSocket,
        t: Throwable,
        response: Response?,
    ) {
        signals.trySend(Signal.Closed(0))
    }
}

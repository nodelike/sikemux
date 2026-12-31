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
    private val token: suspend (fresh: Boolean) -> String?,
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

        fun expired() = Unit
    }

    private enum class Outcome { Reconnect, Stop }

    private enum class Step { Continue, Reconnect, Stop }

    private var job: Job? = null
    private val wake = Channel<Unit>(Channel.CONFLATED)
    private var attempt = 0
    private var joined = false
    private var heartbeatMs = DEFAULT_LIVE_HEARTBEAT_MS
    private var byeAfterMs: Long? = null
    private var lastClose = 0
    private var retriedAuth = false
    private var nextTokenFresh = false
    private var pendingToken: String? = null

    @Volatile private var ended = false

    fun start() {
        if (job?.isActive == true || ended) return
        attempt = 0
        retriedAuth = false
        nextTokenFresh = false
        pendingToken = null
        job = scope.launch { loop() }
    }

    fun stop() {
        job?.cancel()
        job = null
        pendingToken = null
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
                } catch (problem: AccountProblem) {
                    if (problem.status == AccountProblem.UNAUTHORIZED) {
                        listener.expired()
                        Outcome.Stop
                    } else {
                        Outcome.Reconnect
                    }
                } catch (ignored: Exception) {
                    Outcome.Reconnect
                }
            if (outcome == Outcome.Stop) return
            if (joined) listener.lost()
            joined = false
            val wait =
                byeAfterMs?.let { it + Random.nextLong(0, BYE_JITTER_MS) }
                    ?: retryDelayMillis(attempt, Random.nextDouble()).let {
                        if (lastClose == LiveCloseCode.OVER_LIMIT) maxOf(it, OVER_LIMIT_MS) else it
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
                is Signal.Message ->
                    when (handle(socket, parseLiveServerMessage(signal.text))) {
                        Step.Continue -> Unit
                        Step.Reconnect -> return Outcome.Reconnect
                        Step.Stop -> return Outcome.Stop
                    }
            }
        }
    }

    private suspend fun closed(code: Int): Outcome {
        lastClose = code
        return when (code) {
            LiveCloseCode.REVOKED -> {
                end(RevokeReason.REMOVED)
                Outcome.Stop
            }
            LiveCloseCode.REPLACED -> Outcome.Stop
            LiveCloseCode.UNAUTHENTICATED -> handleUnauthenticatedClose()
            else -> Outcome.Reconnect
        }
    }

    private suspend fun handleUnauthenticatedClose(): Outcome {
        if (retriedAuth) {
            listener.expired()
            return Outcome.Stop
        }
        retriedAuth = true
        val refreshed =
            try {
                token(true)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (problem: AccountProblem) {
                return if (problem.status == AccountProblem.UNAUTHORIZED) {
                    listener.expired()
                    Outcome.Stop
                } else {
                    retriedAuth = false
                    nextTokenFresh = true
                    Outcome.Reconnect
                }
            }
        if (refreshed == null) {
            listener.expired()
            return Outcome.Stop
        }
        pendingToken = refreshed
        return Outcome.Reconnect
    }

    private suspend fun handle(
        socket: WebSocket,
        message: LiveServerMessage,
    ): Step {
        when (message) {
            is LiveServerMessage.Challenge -> return answerChallenge(socket, message.value.nonce)
            is LiveServerMessage.Ready -> {
                attempt = 0
                retriedAuth = false
                nextTokenFresh = false
                heartbeatMs = message.value.heartbeatMs
                joined = true
                listener.ready()
            }
            is LiveServerMessage.Events -> if (read(socket, message.value.events)) return Step.Stop
            is LiveServerMessage.Reset -> {
                listener.hostsChanged()
                listener.stashChanged()
            }
            is LiveServerMessage.Ping -> socket.send(LIVE_PONG)
            is LiveServerMessage.Bye -> byeAfterMs = message.value.reconnectAfterMs
            is LiveServerMessage.Revoked -> {
                end(message.value.reason)
                return Step.Stop
            }
            is LiveServerMessage.Pushed, is LiveServerMessage.Presence, LiveServerMessage.Unknown -> Unit
        }
        return Step.Continue
    }

    private suspend fun answerChallenge(
        socket: WebSocket,
        nonce: String,
    ): Step {
        val authToken = pendingToken.also { pendingToken = null } ?: return fetchAndSendHello(socket, nonce)
        socket.send(liveHello(signer.key, signer.signLive(nonce), authToken, config.appVersion))
        return Step.Continue
    }

    private suspend fun fetchAndSendHello(
        socket: WebSocket,
        nonce: String,
    ): Step {
        val fresh = nextTokenFresh
        nextTokenFresh = false
        if (fresh) retriedAuth = true
        val authToken =
            try {
                token(fresh)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (problem: AccountProblem) {
                if (problem.status == AccountProblem.UNAUTHORIZED) {
                    listener.expired()
                    return Step.Stop
                }
                if (fresh) {
                    retriedAuth = false
                    nextTokenFresh = true
                }
                return Step.Reconnect
            }
        if (authToken == null) {
            listener.expired()
            return Step.Stop
        }
        socket.send(liveHello(signer.key, signer.signLive(nonce), authToken, config.appVersion))
        return Step.Continue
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

package com.nodelike.sikemux.browser

import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.BrowserStreamInput
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.TakeoverTabClosedParams
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.isUnsupportedHostCall
import com.nodelike.sikemux.core.problemOf
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

@Stable
class BrowserStreamController(
    private val hub: Hub,
    private val core: String,
    private val tabId: String?,
    private val agentId: String?,
    private val tier: BrowserStreamTier,
    private val scope: CoroutineScope,
    private val transportFactory: () -> BrowserFrameTransport? = {
        hub.live(core).connection?.let(::Phase1JpegStreamTransport)
    },
) {
    private val _state = MutableStateFlow<BrowserStreamState>(BrowserStreamState.Idle)
    val state: StateFlow<BrowserStreamState> = _state.asStateFlow()

    private var activeTransport: BrowserFrameTransport? = null
    private var activeStreamId: String? = null
    private var loopJob: Job? = null

    fun start() {
        if (loopJob?.isActive == true) return
        val transport = transportFactory()
        if (transport == null) {
            _state.value = BrowserStreamState.Unavailable("The host is not connected.")
            return
        }
        activeTransport = transport
        _state.value = BrowserStreamState.Connecting
        loopJob =
            scope.launch {
                runStreamLoop(transport)
            }
    }

    fun sendInput(event: BrowserStreamInput) {
        val streamId = activeStreamId ?: return
        val transport = activeTransport ?: return
        _state.update { current ->
            if (current is BrowserStreamState.Live) current.copy(inputPending = true) else current
        }
        scope.launch {
            try {
                val result = transport.sendInput(streamId, event)
                _state.update { current ->
                    if (current is BrowserStreamState.Live) {
                        current.copy(
                            inputPending = false,
                            frame =
                                current.frame.copy(
                                    url = result.url,
                                    title = result.title,
                                    loading = result.loading,
                                    canGoBack = result.canGoBack,
                                    canGoForward = result.canGoForward,
                                ),
                        )
                    } else {
                        current
                    }
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                _state.update { current ->
                    if (current is BrowserStreamState.Live) current.copy(inputPending = false) else current
                }
            }
        }
    }

    fun stop(notifyHandback: Boolean = false) {
        loopJob?.cancel()
        loopJob = null
        val streamId = activeStreamId
        val transport = activeTransport
        activeStreamId = null
        activeTransport = null
        if (streamId != null && transport != null) {
            scope.launch {
                transport.stop(streamId)
            }
        }
        if (notifyHandback && !tabId.isNullOrBlank() && !agentId.isNullOrBlank()) {
            val connection = hub.live(core).connection
            if (connection != null) {
                scope.launch {
                    runCatching {
                        connection.call(
                            PhoneCall.TakeoverTabClosed,
                            TakeoverTabClosedParams(agentId = agentId, tabId = tabId),
                        )
                    }
                }
            }
        }
    }

    private suspend fun runStreamLoop(transport: BrowserFrameTransport) {
        try {
            val initial = transport.start(tabId = tabId, agentId = agentId, tier = tier)
            activeStreamId = initial.streamId
            _state.value = BrowserStreamState.Live(frame = initial)
            pollFrames(transport, initial)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            reportUnavailable(error)
        } finally {
            val streamId = activeStreamId
            activeStreamId = null
            if (streamId != null) transport.stop(streamId)
        }
    }

    private suspend fun pollFrames(
        transport: BrowserFrameTransport,
        initial: BrowserFrameData,
    ) {
        var failures = 0
        var lastSeq = initial.seq
        var lastBitmap = initial.bitmap
        while (scope.isActive) {
            val next =
                try {
                    transport.nextFrame(streamId = initial.streamId, afterSeq = lastSeq, tier = tier)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Exception) {
                    if (isUnsupportedHostCall(error)) {
                        reportUnavailable(error)
                        return
                    }
                    failures += 1
                    if (failures >= MAX_CONSECUTIVE_FAILURES) {
                        _state.value = BrowserStreamState.Unavailable(problemOf(error))
                        return
                    }
                    delay(RETRY_BACKOFF_MS)
                    continue
                }
            failures = 0
            lastSeq = next.seq
            if (next.bitmap != null) lastBitmap = next.bitmap
            val mergedFrame = next.copy(bitmap = lastBitmap)
            _state.update { current ->
                val pending = (current as? BrowserStreamState.Live)?.inputPending == true
                BrowserStreamState.Live(frame = mergedFrame, inputPending = pending)
            }
        }
    }

    private fun reportUnavailable(error: Throwable) {
        val olderCore = isUnsupportedHostCall(error)
        val reason =
            if (olderCore) {
                "Update Sikemux on this host for live browser streaming."
            } else {
                problemOf(error)
            }
        _state.value = BrowserStreamState.Unavailable(reason = reason, olderCore = olderCore)
    }
}

private const val MAX_CONSECUTIVE_FAILURES = 4
private const val RETRY_BACKOFF_MS = 450L

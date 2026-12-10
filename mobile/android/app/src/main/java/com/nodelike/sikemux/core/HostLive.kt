package com.nodelike.sikemux.core

import androidx.compose.runtime.Stable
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
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.CoreListener
import uniffi.sikemux_mobile.MobileException
import java.io.Closeable
import java.util.UUID
import kotlin.random.Random

@Stable
class HostLive internal constructor(
    val core: String,
    private val scope: CoroutineScope,
    private val coordinator: HostCoordinator?,
    private val mainDispatcher: CoroutineDispatcher = Dispatchers.Main.immediate,
    private val defaultDispatcher: CoroutineDispatcher = Dispatchers.Default,
    private val clockMs: () -> Long = System::currentTimeMillis,
    initialPhase: HostPhase = HostPhase.Connecting(),
    initialQuiet: Boolean = true,
) : Closeable {
    private val _state =
        MutableStateFlow(HostSnapshot(core = core, phase = initialPhase, quietReconnect = initialQuiet))
    val state: StateFlow<HostSnapshot> = _state.asStateFlow()

    val currentSnapshot: HostSnapshot get() = _state.value
    val isOpen: Boolean get() = _state.value.isOpen
    val settled: Boolean get() = _state.value.settled

    @Volatile
    var connection: ConnectionInterface? = null
        internal set

    internal var rawView: DeviceView? = null
    internal val overlays = mutableListOf<ViewOverlay>()
    internal var watchers: Int = 0
    internal var attempt: Int = 0
    internal var openedAtMs: Long? = null
    internal var lastActivityAtMs: Long? = null
    internal var tryingSinceMs: Long? = null
    internal var probing: Boolean = false
    internal var failure: String? = null
    internal var currentListener: CoreListener? = null
    internal var retryJob: Job? = null
    internal var lingerJob: Job? = null
    internal var quietJob: Job? = null
    internal var catalogJob: Job? = null
    internal var dialStallJob: Job? = null
    internal var awaitingView: Boolean = true
    internal val chatListeners = LinkedHashMap<UUID, (List<ChatDelivery>) -> Unit>()

    internal fun hydrateCachedView(view: DeviceView) {
        if (rawView != null) return
        rawView = view
        emit { it.copy(view = projectView()) }
    }

    internal fun addOverlay(
        id: Long,
        transform: (DeviceView) -> DeviceView,
    ): HostOverlayHandle {
        overlays.add(ViewOverlay(id = id, transform = transform))
        syncProjectedView()
        var done = false
        return HostOverlayHandle(
            settle = {
                if (!done) {
                    done = true
                    overlays.firstOrNull { it.id == id }?.settled = true
                }
            },
            rollback = {
                if (!done) {
                    done = true
                    overlays.removeAll { it.id == id }
                    syncProjectedView()
                }
            },
        )
    }

    internal fun open(again: Boolean = false) {
        val coord = coordinator ?: return
        if (coord.isForgotten(core) || coord.isAwayOrBackgrounded || isOpen) return
        if (currentListener != null && !again) return
        retryJob?.cancel()
        if (tryingSinceMs == null) tryingSinceMs = clockMs()
        val problem = if (inReachGrace()) null else failure
        val nextPhase =
            if (currentSnapshot.view != null) HostPhase.Reconnecting(problem) else HostPhase.Connecting(problem)
        setPhase(nextPhase)
        val listener =
            HostEventListener(
                scope = scope,
                mainDispatcher = mainDispatcher,
                defaultDispatcher = defaultDispatcher,
                onDeliver = ::deliver,
                onClosed = { src -> if (currentListener === src && isOpen) drop("The connection closed.") },
            )
        currentListener = listener
        dialStallJob?.cancel()
        dialStallJob =
            scope.launch(mainDispatcher) {
                delay(DIAL_ATTEMPT_WAIT_MS)
                if (currentListener !== listener || connection != null) return@launch
                drop("The host did not answer in time.")
                if (coord.canRefreshEndpoint(setOf(core))) coord.refreshEndpoint()
            }
        scope.launch(mainDispatcher) { dialHost(coord, listener) }
    }

    internal fun probeConnection() {
        val active = connection ?: return
        if (!active.isOpen()) {
            reconnect("The network changed.")
            return
        }
        if (probing) return
        probing = true
        val startedAt = clockMs()
        scope.launch(mainDispatcher) {
            val answered =
                withTimeoutOrNull(PROBE_WAIT_MS) {
                    withContext(defaultDispatcher) { runCatching { active.host() }.isSuccess }
                } == true
            if (connection !== active) return@launch
            probing = false
            val activity = lastActivityAtMs
            if (answered) {
                lastActivityAtMs = clockMs()
            } else if (activity == null || activity < startedAt) {
                reconnect("The network changed.")
            }
        }
    }

    internal fun reconnect(reason: String) {
        closeHost(reason)
        if (coordinator?.canRefreshEndpoint(setOf(core)) == true) coordinator.refreshEndpoint()
        attempt = 0
        tryingSinceMs = clockMs()
        open(again = true)
    }

    internal fun closeHost(reason: String) {
        release()
        failure = null
        tryingSinceMs = null
        setPhase(HostPhase.Offline(problem = reason))
    }

    internal fun release() {
        cancelJobs()
        currentListener = null
        probing = false
        val active = connection
        connection = null
        if (active != null) {
            runCatching { active.disconnect() }
            val seen = lastActivityAtMs ?: openedAtMs
            if (seen != null && coordinator?.isForgotten(core) == false) {
                coordinator.onHostLastSeen(core, seen)
            }
        }
        val opened = openedAtMs
        if (opened != null && clockMs() - opened >= STEADY_MS) attempt = 0
        openedAtMs = null
        lastActivityAtMs = null
    }

    internal fun setPhase(phase: HostPhase) {
        val quietCandidate =
            (phase is HostPhase.Connecting && phase.problem == null) ||
                (phase is HostPhase.Reconnecting && phase.problem == null)
        if (quietCandidate) {
            val elapsed = tryingSinceMs?.let { clockMs() - it } ?: 0L
            val remaining = RECONNECT_UI_GRACE_MS - elapsed
            if (remaining > 0L) {
                emit { it.copy(phase = phase, quietReconnect = true) }
                if (quietJob == null) {
                    quietJob =
                        scope.launch(mainDispatcher) {
                            delay(remaining)
                            quietJob = null
                            emit { it.copy(quietReconnect = false) }
                        }
                }
                return
            }
        }
        quietJob?.cancel()
        quietJob = null
        emit { it.copy(phase = phase, quietReconnect = false) }
    }

    override fun close() {
        cancelJobs()
        currentListener = null
        probing = false
        val active = connection
        connection = null
        if (active != null) runCatching { active.disconnect() }
        chatListeners.clear()
    }

    private suspend fun dialHost(
        coord: HostCoordinator,
        listener: CoreListener,
    ) {
        val conn =
            try {
                coord.dial(core, listener)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Throwable) {
                if (currentListener === listener) drop(problemOf(error), error)
                return
            } finally {
                dialStallJob?.cancel()
                dialStallJob = null
            }
        val stillWanted =
            currentListener === listener && watchers > 0 && !coord.isForgotten(core) && !coord.isAwayOrBackgrounded
        if (!stillWanted) {
            runCatching { conn.disconnect() }
            if (currentListener === listener) {
                currentListener = null
                setPhase(HostPhase.Offline("Not in use."))
            }
            return
        }
        onConnected(coord, conn)
    }

    private fun onConnected(
        coord: HostCoordinator,
        conn: ConnectionInterface,
    ) {
        val now = clockMs()
        openedAtMs = now
        lastActivityAtMs = now
        tryingSinceMs = null
        failure = null
        connection = conn
        awaitingView = true
        setPhase(HostPhase.Online)
        coord.onHostOpened(core, conn)
        catalogJob?.cancel()
        catalogJob =
            HostMetadataSync.launchCatalogSync(
                scope = scope,
                mainDispatcher = mainDispatcher,
                connection = conn,
                isCurrent = { connection === conn },
                onCatalog = { catalog -> emit { it.copy(catalog = catalog) } },
            )
        HostMetadataSync.launchHostInfoSync(
            scope = scope,
            mainDispatcher = mainDispatcher,
            defaultDispatcher = defaultDispatcher,
            connection = conn,
            isCurrent = { connection === conn },
            onHostInfo = { info ->
                emit { it.copy(hostInfo = info) }
                coord.onHostInfoUpdated(core, info)
            },
        )
    }

    internal fun deliver(
        listener: CoreListener,
        chats: List<ChatDelivery>,
        view: DeviceView?,
        rawJson: String?,
        viewDecodeFailed: Boolean = false,
    ) {
        if (currentListener !== listener) return
        val now = clockMs()
        lastActivityAtMs = now
        if (chats.isNotEmpty()) chatListeners.values.toList().forEach { it(chats) }
        if (viewDecodeFailed) {
            drop("Update this app to connect.", MobileException.Outdated(macIsOlder = false))
            return
        }
        if (view == null) {
            emit { it.copy(lastActivityMs = now) }
            return
        }
        val fresh = awaitingView
        awaitingView = false
        val rawChanged = rawView != view
        if (overlays.any { it.settled }) overlays.removeAll { it.settled }
        rawView = view
        emit { it.copy(view = projectView(), lastActivityMs = now) }
        coordinator?.onViewReceived(core, view, rawJson, rawChanged, fresh)
    }

    private fun drop(
        reason: String,
        error: Throwable? = null,
    ) {
        val wasOpen = isOpen
        release()
        if (wasOpen) tryingSinceMs = clockMs()
        val blocked =
            when (error) {
                is MobileException.Unpaired -> HostBlocked.Unpaired
                is MobileException.Outdated ->
                    HostBlocked.Outdated(if (error.macIsOlder) OutdatedSide.Host else OutdatedSide.Phone)
                else -> null
            }
        if (blocked != null) clearView(unpaired = blocked is HostBlocked.Unpaired)
        failure = reason
        val coord = coordinator
        val holding = blocked == null && watchers > 0 && coord != null && !coord.isAwayOrBackgrounded && inReachGrace()
        val nextPhase =
            when {
                holding && currentSnapshot.view != null -> HostPhase.Reconnecting(null)
                holding -> HostPhase.Connecting(null)
                else -> HostPhase.Offline(problem = reason, blocked = blocked)
            }
        setPhase(nextPhase)
        if (!settled) scheduleRetry()
    }

    private fun clearView(unpaired: Boolean) {
        rawView = null
        overlays.clear()
        emit { it.copy(view = null) }
        if (unpaired) coordinator?.onHostUnpaired(core)
    }

    private fun scheduleRetry() {
        val coord = coordinator ?: return
        if (watchers == 0 || coord.isAwayOrBackgrounded) return
        val base = RETRY_WAITS_MS[attempt.coerceAtMost(RETRY_WAITS_MS.lastIndex)]
        val jittered = (base * (0.8 + Random.nextDouble() * 0.4)).toLong()
        attempt += 1
        retryJob?.cancel()
        retryJob =
            scope.launch(mainDispatcher) {
                delay(jittered)
                open()
            }
    }

    private fun projectView(): DeviceView? {
        var projected = rawView ?: return null
        for (overlay in overlays) projected = overlay.transform(projected)
        return projected
    }

    private fun syncProjectedView() {
        val next = projectView()
        if (next != currentSnapshot.view) emit { it.copy(view = next) }
    }

    private fun emit(transform: (HostSnapshot) -> HostSnapshot) {
        val updated = transform(_state.value)
        _state.value = updated
        coordinator?.onSnapshotChanged(core, updated)
    }

    private fun inReachGrace(): Boolean = tryingSinceMs?.let { clockMs() - it < REACH_GRACE_MS } == true

    private fun cancelJobs() {
        retryJob?.cancel()
        retryJob = null
        lingerJob?.cancel()
        lingerJob = null
        quietJob?.cancel()
        quietJob = null
        catalogJob?.cancel()
        catalogJob = null
        dialStallJob?.cancel()
        dialStallJob = null
    }

    companion object {
        private val RETRY_WAITS_MS = longArrayOf(250L, 750L, 1_500L, 3_000L, 6_000L, 12_000L)
        private const val STEADY_MS = 20_000L
        private const val REACH_GRACE_MS = 15_000L
        private const val PROBE_WAIT_MS = 5_000L
        private const val RECONNECT_UI_GRACE_MS = 1_800L
        private const val DIAL_ATTEMPT_WAIT_MS = 25_000L
    }
}

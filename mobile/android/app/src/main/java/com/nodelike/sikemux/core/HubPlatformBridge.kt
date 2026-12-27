package com.nodelike.sikemux.core

import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.io.Closeable

internal class HubPlatformBridge(
    private val deviceResolver: ServerDeviceResolver,
    private val keptView: KeptView,
    private val networkMonitor: NetworkMonitor?,
    private val scope: CoroutineScope,
    private val mainDispatcher: CoroutineDispatcher,
    private val defaultDispatcher: CoroutineDispatcher,
    private val clockMs: () -> Long,
    private val hostsProvider: () -> Collection<HostLive>,
    private val canRefreshEndpoint: (Set<String>) -> Boolean,
    private val onPhoneOfflineChanged: (Boolean) -> Unit = {},
) : Closeable {
    var away: Boolean = false
        private set
    var backgrounded: Boolean = false
        private set

    private var leftAtMs: Long = 0L
    private var leavingJob: Job? = null
    private var networkJob: Job? = null
    private var networkStateJob: Job? = null
    private var lifecycleBound: Boolean = false

    private val lifecycleObserver =
        object : DefaultLifecycleObserver {
            override fun onStop(owner: LifecycleOwner) = onAppBackground()

            override fun onStart(owner: LifecycleOwner) = onAppForeground()
        }

    fun start() {
        if (!lifecycleBound) {
            lifecycleBound = true
            scope.launch(mainDispatcher) { ProcessLifecycleOwner.get().lifecycle.addObserver(lifecycleObserver) }
        }
        if (networkMonitor != null && networkJob == null) {
            networkMonitor.start()
            onPhoneOfflineChanged(!networkMonitor.state.value.connected)
            networkStateJob =
                scope.launch(mainDispatcher) {
                    networkMonitor.state.collect { state -> onPhoneOfflineChanged(!state.connected) }
                }
            networkJob =
                scope.launch(mainDispatcher) {
                    networkMonitor.changes.collect { change ->
                        if (change.kind != NetworkChangeKind.Lost && change.state.connected) onNetworkChanged()
                    }
                }
        }
    }

    fun onAppBackground() {
        scope.launch(mainDispatcher) {
            tellForeground(false)
            scope.launch { keptView.flush() }
            backgrounded = true
            leftAtMs = clockMs()
            hostsProvider().forEach { it.retryJob?.cancel() }
            leavingJob?.cancel()
            leavingJob =
                scope.launch(mainDispatcher) {
                    delay(AWAY_AFTER_MS)
                    away = true
                    hostsProvider().forEach { it.closeHost("Paused while the app is away.") }
                    deviceResolver.allIdentityStores().forEach { it.goOffline() }
                }
        }
    }

    fun onAppForeground() {
        scope.launch(mainDispatcher) {
            if (!backgrounded) return@launch
            backgrounded = false
            leavingJob?.cancel()
            leavingJob = null
            val wasAway = away || (clockMs() - leftAtMs > AWAY_AFTER_MS)
            away = false
            deviceResolver.allRelayDirectories().forEach { it.askAgain() }
            if (wasAway) resumeAfterAway() else resumeWarm()
        }
    }

    fun onNetworkChanged() {
        scope.launch(mainDispatcher) {
            if (away || backgrounded) return@launch
            deviceResolver.allIdentityStores().forEach { it.notifyNetworkChange() }
            val toOpen = mutableListOf<HostLive>()
            for (found in hostsProvider()) {
                if (found.connection != null) {
                    found.probeConnection()
                } else if (found.watchers > 0 && !found.settled) {
                    toOpen.add(found)
                }
            }
            if (toOpen.isNotEmpty() && canRefreshEndpoint(toOpen.mapTo(HashSet()) { it.core })) {
                deviceResolver.allIdentityStores().forEach { it.refreshDevice() }
            }
            toOpen.forEach { found ->
                found.attempt = 0
                found.open(again = true)
            }
        }
    }

    override fun close() {
        networkStateJob?.cancel()
        networkStateJob = null
        networkJob?.cancel()
        networkJob = null
        networkMonitor?.close()
        leavingJob?.cancel()
        leavingJob = null
    }

    private fun resumeAfterAway() {
        hostsProvider().filter { it.connection != null }.forEach { it.closeHost("Reconnecting.") }
        deviceResolver.allIdentityStores().forEach { it.refreshDevice() }
        hostsProvider()
            .filter { it.watchers > 0 && it.currentSnapshot.blocked !is HostBlocked.Unpaired }
            .forEach { found ->
                found.attempt = 0
                found.tryingSinceMs = clockMs()
                found.open(again = true)
            }
    }

    private fun resumeWarm() {
        tellForeground(true)
        deviceResolver.allIdentityStores().forEach { it.notifyNetworkChange() }
        val toOpen = mutableListOf<HostLive>()
        for (found in hostsProvider()) {
            if (found.connection != null) {
                found.probeConnection()
            } else if (found.watchers > 0 && found.currentSnapshot.blocked !is HostBlocked.Unpaired) {
                toOpen.add(found)
            }
        }
        val shouldRefresh =
            toOpen.any { it.currentListener != null } &&
                canRefreshEndpoint(toOpen.mapTo(HashSet()) { it.core })
        if (shouldRefresh) deviceResolver.allIdentityStores().forEach { it.refreshDevice() }
        toOpen.forEach { found ->
            found.attempt = 0
            found.tryingSinceMs = clockMs()
            found.open(again = true)
        }
    }

    private fun tellForeground(foreground: Boolean) {
        hostsProvider().mapNotNull { it.connection }.forEach { conn ->
            scope.launch(defaultDispatcher) { runCatching { conn.setForeground(foreground) } }
        }
    }

    companion object {
        private const val AWAY_AFTER_MS = 120_000L
    }
}

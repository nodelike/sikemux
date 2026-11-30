package com.nodelike.sikemux.core

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import androidx.compose.runtime.Immutable
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import java.io.Closeable
import java.util.concurrent.atomic.AtomicBoolean

@Immutable
enum class NetworkTransport {
    Wifi,
    Cellular,
    Ethernet,
    Vpn,
    Other,
    None,
}

@Immutable
data class NetworkState(
    val connected: Boolean,
    val transport: NetworkTransport,
    val pathKey: String,
) {
    companion object {
        val Disconnected = NetworkState(connected = false, transport = NetworkTransport.None, pathKey = "none")
    }
}

@Immutable
enum class NetworkChangeKind {
    Regained,
    Switched,
    Lost,
}

@Immutable
data class NetworkTransition(
    val kind: NetworkChangeKind,
    val state: NetworkState,
)

class NetworkMonitor(
    context: Context,
) : Closeable {
    private val connectivityManager =
        context.applicationContext.getSystemService(ConnectivityManager::class.java)

    private val _state = MutableStateFlow(readCurrentState())
    val state: StateFlow<NetworkState> = _state.asStateFlow()

    private val _changes =
        MutableSharedFlow<NetworkTransition>(
            extraBufferCapacity = 16,
            onBufferOverflow = BufferOverflow.DROP_OLDEST,
        )
    val changes: SharedFlow<NetworkTransition> = _changes.asSharedFlow()

    private val started = AtomicBoolean(false)
    private var lastPathKey: String? = _state.value.pathKey

    private val callback =
        object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                refresh()
            }

            override fun onCapabilitiesChanged(
                network: Network,
                networkCapabilities: NetworkCapabilities,
            ) {
                refresh()
            }

            override fun onLost(network: Network) {
                refresh()
            }
        }

    fun start() {
        if (!started.compareAndSet(false, true)) return
        val manager = connectivityManager ?: return
        try {
            manager.registerDefaultNetworkCallback(callback)
        } catch (_: RuntimeException) {
            started.set(false)
        }
    }

    override fun close() {
        if (!started.compareAndSet(true, false)) return
        try {
            connectivityManager?.unregisterNetworkCallback(callback)
        } catch (_: RuntimeException) {
            // Callback already unregistered.
        }
    }

    private fun refresh() {
        val previous = _state.value
        val next = readCurrentState()
        val prevKey = lastPathKey
        lastPathKey = next.pathKey
        _state.value = next
        if (prevKey == null || prevKey == next.pathKey) return
        val kind =
            when {
                !next.connected -> NetworkChangeKind.Lost
                !previous.connected -> NetworkChangeKind.Regained
                else -> NetworkChangeKind.Switched
            }
        _changes.tryEmit(NetworkTransition(kind = kind, state = next))
    }

    private fun readCurrentState(): NetworkState {
        val manager = connectivityManager ?: return NetworkState.Disconnected
        val active = manager.activeNetwork ?: return NetworkState.Disconnected
        val caps = manager.getNetworkCapabilities(active) ?: return NetworkState.Disconnected
        val hasInternet = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
        val validated = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
        if (!hasInternet) return NetworkState.Disconnected
        val transport = resolveTransport(caps)
        val key = "${active.networkHandle}:${transport.name}:$validated"
        return NetworkState(connected = true, transport = transport, pathKey = key)
    }

    private fun resolveTransport(caps: NetworkCapabilities): NetworkTransport =
        when {
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> NetworkTransport.Wifi
            caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> NetworkTransport.Cellular
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> NetworkTransport.Ethernet
            caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) -> NetworkTransport.Vpn
            else -> NetworkTransport.Other
        }
}

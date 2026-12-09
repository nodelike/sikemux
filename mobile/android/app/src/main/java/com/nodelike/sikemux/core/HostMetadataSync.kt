package com.nodelike.sikemux.core

import android.util.Log
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.CoreEvent
import uniffi.sikemux_mobile.CoreListener

internal class HostEventListener(
    private val scope: CoroutineScope,
    private val mainDispatcher: CoroutineDispatcher,
    private val defaultDispatcher: CoroutineDispatcher,
    private val onDeliver: (CoreListener, List<ChatDelivery>, DeviceView?, String?, Boolean) -> Unit,
    private val onClosed: (CoreListener) -> Unit,
) : CoreListener {
    override fun events(events: List<CoreEvent>) {
        val chats = ArrayList<ChatDelivery>()
        var latestViewJson: String? = null
        for (event in events) {
            when (event) {
                is CoreEvent.Chat -> chats.add(ChatDelivery(event.agentId, event.seq, event.changesJson))
                is CoreEvent.View -> latestViewJson = event.viewJson
            }
        }
        if (chats.isEmpty() && latestViewJson == null) return
        scope.launch(defaultDispatcher) {
            var decoded: DeviceView? = null
            var viewDecodeFailed = false
            latestViewJson?.let { raw ->
                val parsed = runCatching { WireJson.decodeFromString<DeviceView>(raw) }
                decoded = parsed.getOrNull()
                if (parsed.isFailure) {
                    viewDecodeFailed = true
                    runCatching { Log.w("SikemuxHub", "Failed to decode DeviceView", parsed.exceptionOrNull()) }
                }
            }
            withContext(mainDispatcher) {
                onDeliver(this@HostEventListener, chats, decoded, latestViewJson, viewDecodeFailed)
            }
        }
    }

    override fun closed() {
        scope.launch(mainDispatcher) { onClosed(this@HostEventListener) }
    }
}

internal object HostMetadataSync {
    private const val CATALOG_MAX_RETRIES = 5

    fun launchCatalogSync(
        scope: CoroutineScope,
        mainDispatcher: CoroutineDispatcher,
        connection: ConnectionInterface,
        isCurrent: () -> Boolean,
        onCatalog: (List<CatalogAgent>) -> Unit,
    ): Job =
        scope.launch(mainDispatcher) {
            var waitMs = 1_000L
            for (index in 0..CATALOG_MAX_RETRIES) {
                try {
                    val catalog = connection.call(PhoneCall.AgentCatalog)
                    if (isCurrent()) onCatalog(catalog)
                    return@launch
                } catch (_: HostCallError.Refused) {
                    return@launch
                } catch (_: HostCallError.Unpaired) {
                    return@launch
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    if (index == CATALOG_MAX_RETRIES) return@launch
                }
                delay(waitMs)
                if (!isCurrent()) return@launch
                waitMs = (waitMs * 2L).coerceAtMost(30_000L)
            }
        }

    fun launchHostInfoSync(
        scope: CoroutineScope,
        mainDispatcher: CoroutineDispatcher,
        defaultDispatcher: CoroutineDispatcher,
        connection: ConnectionInterface,
        isCurrent: () -> Boolean,
        onHostInfo: (HostInfo) -> Unit,
    ): Job =
        scope.launch(mainDispatcher) {
            val info =
                withContext(defaultDispatcher) {
                    val raw = runCatching { connection.host() }.getOrNull() ?: return@withContext null
                    runCatching { WireJson.decodeFromString<HostInfo>(raw) }.getOrNull()
                } ?: return@launch
            if (isCurrent()) onHostInfo(info)
        }
}

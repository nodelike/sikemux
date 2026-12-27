package com.nodelike.sikemux.core

import android.util.Log
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.builtins.ListSerializer
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.CoreEvent
import uniffi.sikemux_mobile.CoreListener

internal class HostEventListener(
    scope: CoroutineScope,
    private val mainDispatcher: CoroutineDispatcher,
    defaultDispatcher: CoroutineDispatcher,
    private val onDeliver: (CoreListener, List<ChatDelivery>, DeviceView?, String?, Boolean) -> Unit,
    private val onClosed: (CoreListener) -> Unit,
) : CoreListener {
    private sealed interface Incoming {
        data class Batch(val chats: List<ChatDelivery>, val viewJson: String?) : Incoming

        data object Closed : Incoming
    }

    // Serializes batches in strict FIFO order so a slow DeviceView decode never lets a later
    // chat sequence overtake an earlier one and trigger a resync storm.
    private val queue = Channel<Incoming>(Channel.UNLIMITED)

    init {
        scope.launch(defaultDispatcher) { drain() }
    }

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
        queue.trySend(Incoming.Batch(chats, latestViewJson))
    }

    override fun closed() {
        queue.trySend(Incoming.Closed)
    }

    private suspend fun drain() {
        var keepRunning = true
        while (keepRunning) {
            val first = queue.receiveCatching().getOrNull() ?: return
            if (first is Incoming.Closed) {
                deliverClosed()
                return
            }
            val (chats, latestViewJson, sawClosed) = coalescePending(first as Incoming.Batch)
            deliverBatch(chats, latestViewJson)
            if (sawClosed) {
                deliverClosed()
                keepRunning = false
            }
        }
    }

    private fun coalescePending(first: Incoming.Batch): Triple<List<ChatDelivery>, String?, Boolean> {
        val chats = ArrayList<ChatDelivery>(first.chats)
        var latestViewJson = first.viewJson
        var sawClosed = false
        var next = queue.tryReceive().getOrNull()
        while (next != null && !sawClosed) {
            when (next) {
                is Incoming.Batch -> {
                    chats.addAll(next.chats)
                    if (next.viewJson != null) latestViewJson = next.viewJson
                }
                Incoming.Closed -> sawClosed = true
            }
            if (!sawClosed) next = queue.tryReceive().getOrNull()
        }
        return Triple(chats, latestViewJson, sawClosed)
    }

    private suspend fun deliverBatch(
        chats: List<ChatDelivery>,
        latestViewJson: String?,
    ) {
        val decodedChats = decodeChats(chats)
        var decodedView: DeviceView? = null
        var viewDecodeFailed = false
        latestViewJson?.let { raw ->
            val parsed = runCatching { WireJson.decodeFromString<DeviceView>(raw) }
            decodedView = parsed.getOrNull()
            if (parsed.isFailure) {
                viewDecodeFailed = true
                runCatching { Log.w("SikemuxHub", "Failed to decode DeviceView", parsed.exceptionOrNull()) }
            }
        }
        withContext(mainDispatcher) {
            onDeliver(this@HostEventListener, decodedChats, decodedView, latestViewJson, viewDecodeFailed)
        }
    }

    private suspend fun deliverClosed() {
        queue.close()
        withContext(mainDispatcher) { onClosed(this@HostEventListener) }
    }

    private fun decodeChats(chats: List<ChatDelivery>): List<ChatDelivery> {
        if (chats.isEmpty()) return chats
        return chats.map { delivery ->
            val parsed = runCatching { WireJson.decodeFromString(changesSerializer, delivery.changesJson) }
            val changes = parsed.getOrNull()
            if (changes != null) {
                delivery.copy(decodedChanges = changes)
            } else {
                delivery.copy(decodeFailed = true)
            }
        }
    }

    companion object {
        private val changesSerializer = ListSerializer(ChatChange.serializer())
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

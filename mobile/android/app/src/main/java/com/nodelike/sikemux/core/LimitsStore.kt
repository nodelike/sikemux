package com.nodelike.sikemux.core

import androidx.compose.runtime.Stable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.MobileException

@Stable
class LimitsStore(
    private val hub: Hub,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    private val _state = MutableStateFlow(LimitsState())
    val state: StateFlow<LimitsState> = _state.asStateFlow()

    var onUsagesChanged: ((Map<String, List<AccountUsage>>, Long) -> Unit)? = null

    private val lastAttemptMs = HashMap<String, Long>()

    suspend fun refreshIfDue(coreFilter: String? = null) {
        val now = clockMs()
        val targets =
            hub.openConnections()
                .filter { (core, _) -> coreFilter == null || core == coreFilter }
                .filter { (core, _) ->
                    val last = lastAttemptMs[core] ?: 0L
                    now - last >= EVERY_MS || _state.value.byHost[core] == null
                }
        if (targets.isEmpty()) return
        targets.forEach { (core, _) -> lastAttemptMs[core] = now }
        fetchTargets(targets = targets, liveRefresh = false, nowMs = now, markRefreshing = false)
    }

    suspend fun refreshNow(coreFilter: String? = null) {
        val now = clockMs()
        val targets =
            hub.openConnections()
                .filter { (core, _) -> coreFilter == null || core == coreFilter }
        if (targets.isEmpty()) {
            _state.update { it.copy(refreshing = false) }
            return
        }
        targets.forEach { (core, _) -> lastAttemptMs[core] = now }
        fetchTargets(targets = targets, liveRefresh = true, nowMs = now, markRefreshing = true)
    }

    suspend fun useReset(
        core: String,
        launcher: String,
        kindId: String?,
    ) {
        val key = resetKey(core, launcher, kindId)
        val connection =
            hub.openConnections().firstOrNull { (hostCore, _) -> hostCore == core }?.second
        if (connection == null) {
            _state.update {
                it.copy(
                    resettingKey = null,
                    feedback = ResetFeedback(key, "Host offline.", isError = true),
                )
            }
            return
        }

        _state.update { it.copy(resettingKey = key, feedback = null) }
        val result =
            withContext(ioDispatcher) {
                try {
                    Result.success(
                        connection.call(
                            PhoneCall.UseAgentReset,
                            UsingReset(launcher = launcher, kind = kindId),
                        ),
                    )
                } catch (err: CancellationException) {
                    throw err
                } catch (err: HostCallError) {
                    Result.failure(err)
                } catch (err: MobileException) {
                    Result.failure(err)
                }
            }

        val feedback =
            result.fold(
                onSuccess = { used ->
                    when (used.outcome) {
                        ResetOutcome.RESET -> ResetFeedback(key, "Quota reset.")
                        ResetOutcome.NOTHING_TO_RESET -> ResetFeedback(key, "Nothing to reset yet.")
                        ResetOutcome.NO_RESET -> ResetFeedback(key, "No resets left.", isError = true)
                        ResetOutcome.UNKNOWN -> ResetFeedback(key, "Updated.")
                    }
                },
                onFailure = { err ->
                    ResetFeedback(key, err.message?.takeIf(String::isNotBlank) ?: "Couldn't use reset.", isError = true)
                },
            )
        _state.update { it.copy(resettingKey = null, feedback = feedback) }
        if (result.getOrNull()?.outcome == ResetOutcome.RESET) {
            refreshNow(coreFilter = core)
        }
    }

    fun clearFeedback() {
        _state.update { it.copy(feedback = null) }
    }

    fun forgetHost(core: String) {
        lastAttemptMs.remove(core)
        val now = clockMs()
        var updatedMap: Map<String, List<AccountUsage>> = emptyMap()
        _state.update { current ->
            val nextByHost = current.byHost - core
            updatedMap = nextByHost
            current.copy(
                byHost = nextByHost,
                readAtByHost = current.readAtByHost - core,
            )
        }
        onUsagesChanged?.invoke(updatedMap, now)
    }

    fun forget() {
        lastAttemptMs.clear()
        _state.value = LimitsState()
        onUsagesChanged?.invoke(emptyMap(), clockMs())
    }

    private suspend fun fetchTargets(
        targets: List<Pair<String, ConnectionInterface>>,
        liveRefresh: Boolean,
        nowMs: Long,
        markRefreshing: Boolean,
    ) {
        if (markRefreshing) {
            _state.update { it.copy(refreshing = true, problem = null) }
        }
        val outcomes =
            withContext(ioDispatcher) {
                coroutineScope {
                    targets.map { (core, connection) ->
                        async { fetchOne(core, connection, liveRefresh) }
                    }.awaitAll()
                }
            }

        val successes = outcomes.mapNotNull { it.accounts?.let { list -> it.core to list } }
        val firstFailure = outcomes.firstNotNullOfOrNull { it.error }
        var updatedMap: Map<String, List<AccountUsage>> = emptyMap()
        _state.update { current ->
            val nextByHost = current.byHost.toMutableMap()
            val nextReadAt = current.readAtByHost.toMutableMap()
            successes.forEach { (core, list) ->
                nextByHost[core] = list
                nextReadAt[core] = nowMs
            }
            updatedMap = nextByHost
            current.copy(
                byHost = nextByHost,
                readAtByHost = nextReadAt,
                refreshing = false,
                problem = if (markRefreshing && successes.isEmpty()) firstFailure else null,
            )
        }
        if (successes.isNotEmpty()) {
            onUsagesChanged?.invoke(updatedMap, nowMs)
        }
    }

    private suspend fun fetchOne(
        core: String,
        connection: ConnectionInterface,
        liveRefresh: Boolean,
    ): FetchOutcome {
        val useLive = liveRefresh && hub.device(core)?.access == DeviceAccess.FULL
        if (useLive) {
            val liveResult = callUsages(connection, PhoneCall.ReadAgentUsages)
            if (liveResult.accounts != null) return liveResult.copy(core = core)
        }
        return callUsages(connection, PhoneCall.AgentUsages).copy(core = core)
    }

    private suspend fun callUsages(
        connection: ConnectionInterface,
        call: PhoneCallable<NoParams, List<AccountUsage>>,
    ): FetchOutcome =
        try {
            FetchOutcome(core = "", accounts = connection.call(call))
        } catch (err: CancellationException) {
            throw err
        } catch (err: HostCallError) {
            FetchOutcome(core = "", error = err.message ?: "Couldn't read limits.")
        } catch (err: MobileException) {
            FetchOutcome(core = "", error = err.message ?: "Couldn't reach host.")
        }

    private data class FetchOutcome(
        val core: String,
        val accounts: List<AccountUsage>? = null,
        val error: String? = null,
    )

    companion object {
        const val EVERY_MS = 5 * 60_000L

        fun resetKey(
            core: String,
            launcher: String,
            kindId: String?,
        ): String = "$core:$launcher:${kindId.orEmpty()}"
    }
}

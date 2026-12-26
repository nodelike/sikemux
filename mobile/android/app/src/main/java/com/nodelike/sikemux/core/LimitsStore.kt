package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.MobileException

@Immutable
data class LimitsState(
    val byHost: Map<String, List<AccountUsage>> = emptyMap(),
    val refreshing: Boolean = false,
    val reset: LimitReset? = null,
    val problem: String? = null,
)

/** A reset the person asked for, from the press to the row that says it is done. */
@Immutable
data class LimitReset(
    val account: String,
    val kind: String,
    /** The limit it refills; none when it starts every used-up one over. */
    val what: String?,
    val stage: Stage,
) {
    @Immutable
    sealed interface Stage {
        /** Seconds left to take it back. */
        @Immutable
        data class Held(
            val left: Int,
        ) : Stage

        data object Sending : Stage

        data object Done : Stage

        @Immutable
        data class Failed(
            val why: String,
        ) : Stage
    }

    val busy: Boolean get() = stage is Stage.Held || stage == Stage.Sending
}

@Stable
class LimitsStore(
    private val hub: Hub,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val clockMs: () -> Long = System::currentTimeMillis,
) {
    private val _state = MutableStateFlow(LimitsState())
    val state: StateFlow<LimitsState> = _state.asStateFlow()

    var onUsagesChanged: ((Map<String, List<AccountUsage>>, Long) -> Unit)? = null

    private val lastAttemptMs = HashMap<String, Long>()
    private var resetJob: Job? = null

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

    /** Holds the reset for a few seconds in which it can be taken back, then sends it. It outlives the sheet. */
    fun hold(
        kind: ResetKind,
        account: LimitAccount,
    ) {
        if (_state.value.reset?.busy == true) return
        resetJob?.cancel()
        val held = LimitReset(account.id, kind.label, account.refilledBy(kind), LimitReset.Stage.Held(HOLD_SECONDS))
        _state.update { it.copy(reset = held) }
        resetJob =
            scope.launch {
                for (left in HOLD_SECONDS - 1 downTo 0) {
                    delay(SECOND_MS)
                    setStage(if (left > 0) LimitReset.Stage.Held(left) else LimitReset.Stage.Sending)
                }
                send(kind, account)
            }
    }

    fun undoReset() {
        if (_state.value.reset?.stage !is LimitReset.Stage.Held) return
        resetJob?.cancel()
        _state.update { it.copy(reset = null) }
    }

    private suspend fun send(
        kind: ResetKind,
        account: LimitAccount,
    ) {
        val connection = hub.openConnections().firstOrNull { (core, _) -> core == account.core }?.second
        if (connection == null) {
            setStage(LimitReset.Stage.Failed("The host is offline"))
            return
        }
        val stage =
            withContext(ioDispatcher) {
                try {
                    val asked = UsingReset(launcher = account.usage.launcher, kind = kind.id)
                    when (connection.call(PhoneCall.UseAgentReset, asked).outcome) {
                        ResetOutcome.RESET, ResetOutcome.UNKNOWN -> LimitReset.Stage.Done
                        ResetOutcome.NOTHING_TO_RESET -> LimitReset.Stage.Failed("Nothing to reset yet")
                        ResetOutcome.NO_RESET -> LimitReset.Stage.Failed("No resets left")
                    }
                } catch (err: CancellationException) {
                    throw err
                } catch (_: HostCallError) {
                    LimitReset.Stage.Failed("Could not use the reset")
                } catch (_: MobileException) {
                    LimitReset.Stage.Failed("Could not use the reset")
                }
            }
        setStage(stage)
        if (stage != LimitReset.Stage.Done) return
        refreshNow(coreFilter = account.core)
        delay(DONE_SHOWS_MS)
        _state.update { it.copy(reset = null) }
    }

    private fun setStage(stage: LimitReset.Stage) {
        _state.update { it.copy(reset = it.reset?.copy(stage = stage)) }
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
            )
        }
        onUsagesChanged?.invoke(updatedMap, now)
    }

    fun forget() {
        lastAttemptMs.clear()
        resetJob?.cancel()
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
            successes.forEach { (core, list) -> nextByHost[core] = list }
            updatedMap = nextByHost
            current.copy(
                byHost = nextByHost,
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
        private const val HOLD_SECONDS = 5
        private const val SECOND_MS = 1_000L
        private const val DONE_SHOWS_MS = 2_800L
    }
}

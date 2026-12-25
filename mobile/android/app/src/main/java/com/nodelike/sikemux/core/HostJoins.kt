package com.nodelike.sikemux.core

import androidx.compose.runtime.Stable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import uniffi.sikemux_mobile.JoinAnswer
import uniffi.sikemux_mobile.MobileException
import java.io.File

@Stable
class HostJoins(
    heldFile: File,
    private val identityStore: DeviceIdentityStore,
    private val hub: Hub,
    private val fetchTicketJson: suspend (hostCore: String) -> String,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val clockMs: () -> Long = System::currentTimeMillis,
    private val onJoinedHost: (String) -> Unit = {},
    private val identityStoreFor: (ServerId) -> DeviceIdentityStore = { identityStore },
    private val fetchTicketFor: (suspend (ServerId, String) -> String)? = null,
) {
    private val heldStore = HeldHostsStore(heldFile, scope, ioDispatcher)
    private val _states = MutableStateFlow<Map<String, HostJoinState>>(emptyMap())
    val states: StateFlow<Map<String, HostJoinState>> = _states.asStateFlow()

    private val stateLock = Any()
    private val running = LinkedHashMap<String, Job>()
    private val hostServers = LinkedHashMap<String, ServerId>()
    private val serverGenerations = LinkedHashMap<ServerId, Long>()
    private var accountsByServer: Map<ServerId, String> = emptyMap()

    suspend fun followAccount(nextAccountId: String?) {
        followAccounts(if (nextAccountId == null) emptyMap() else mapOf(ServerId.CLOUD to nextAccountId))
    }

    suspend fun followAccounts(nextAccounts: Map<ServerId, String>) {
        val (jobsToCancel, addedOrChanged) =
            synchronized(stateLock) {
                if (nextAccounts == accountsByServer) return
                val previous = accountsByServer
                val removed = previous.keys.filter { nextAccounts[it] != previous[it] }
                val added =
                    nextAccounts.entries.mapNotNull { (id, account) ->
                        if (previous[id] != account) Triple(id, account, bumpGenerationLocked(id)) else null
                    }
                for (id in removed) {
                    if (id !in nextAccounts) bumpGenerationLocked(id)
                }
                accountsByServer = nextAccounts.toMap()
                removed.flatMap(::clearServerStateLocked) to added
            }

        jobsToCancel.forEach { it.cancel() }
        if (addedOrChanged.isEmpty()) return

        val loaded = addedOrChanged.map { (id, account, gen) -> Triple(id, gen, heldStore.read(id, account)) }
        synchronized(stateLock) {
            val updated = LinkedHashMap(_states.value)
            for ((serverId, expectedGen, held) in loaded) {
                if (serverGenerations[serverId] != expectedGen) continue
                for ((core, failure) in held) {
                    if (updated.containsKey(core)) continue
                    hostServers[core] = serverId
                    updated[core] = HostJoinState.Stopped(failure)
                }
            }
            _states.value = updated
        }
    }

    suspend fun forgetServer(serverId: ServerId) {
        val (jobsToCancel, deleteJob) =
            synchronized(stateLock) {
                accountsByServer = accountsByServer - serverId
                bumpGenerationLocked(serverId)
                clearServerStateLocked(serverId) to heldStore.enqueueDelete(serverId)
            }
        jobsToCancel.forEach { it.cancel() }
        deleteJob.start()
        deleteJob.join()
    }

    fun joinNew(hosts: List<AccountHostDescriptor>) {
        if (!hub.paired.value.loaded) return
        val eligible =
            synchronized(stateLock) {
                if (accountsByServer.isEmpty()) return
                val current = _states.value
                hosts.filter {
                    accountsByServer.containsKey(it.serverId) &&
                        !current.containsKey(it.key) &&
                        hub.device(it.key) == null
                }
            }
        eligible.forEach(::startJoin)
    }

    fun retry(host: AccountHostDescriptor) {
        val resolvedHost =
            synchronized(stateLock) {
                if (running.containsKey(host.key)) return
                val server =
                    if (!host.serverId.isCloud) {
                        host.serverId
                    } else {
                        hostServers[host.key] ?: accountsByServer.keys.singleOrNull() ?: ServerId.CLOUD
                    }
                if (server == host.serverId) host else host.copy(serverId = server)
            }
        startJoin(resolvedHost)
    }

    fun forgotHost(
        core: String,
        serverId: ServerId? = null,
    ) {
        val (jobToCancel, persistJob) =
            synchronized(stateLock) {
                val cancelled = running.remove(core)
                val resolved = resolveServerIdLocked(core, serverId)
                if (resolved != null && accountsByServer.containsKey(resolved)) {
                    val failure = JoinFailure("Forgotten on this phone", "Try again to use it here.", held = true)
                    setStoppedLocked(core, resolved, failure)
                    cancelled to persistHeldLocked(resolved)
                } else {
                    cancelled to null
                }
            }
        jobToCancel?.cancel()
        persistJob?.start()
    }

    private fun startJoin(host: AccountHostDescriptor) {
        val (clearHeldJob, joinJob) =
            synchronized(stateLock) {
                if (running.containsKey(host.key)) return
                val account = accountsByServer[host.serverId] ?: return
                val wasHeld = (_states.value[host.key] as? HostJoinState.Stopped)?.failure?.held == true
                hostServers[host.key] = host.serverId
                setJoinStateLocked(host.key, HostJoinState.Joining())
                val clearJob = if (wasHeld) persistHeldLocked(host.serverId) else null
                lateinit var job: Job
                job =
                    scope.launch(ioDispatcher, start = CoroutineStart.LAZY) {
                        runJoinJob(host, account, job, clearJob)
                    }
                running[host.key] = job
                clearJob to job
            }
        clearHeldJob?.start()
        joinJob.start()
    }

    private suspend fun runJoinJob(
        host: AccountHostDescriptor,
        activeAccount: String,
        job: Job,
        clearHeldJob: Job?,
    ) {
        try {
            performJoin(host, activeAccount, job)
            val finished =
                synchronized(stateLock) {
                    val ok = isCurrentLocked(host, activeAccount, job)
                    if (ok) {
                        running.remove(host.key)
                        hostServers.remove(host.key)
                        setJoinStateLocked(host.key, null)
                    }
                    ok
                }
            if (!finished) return
            clearHeldJob?.join()
            onJoinedHost(host.key)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Throwable) {
            val failure =
                (error as? JoinFailedException)?.failure
                    ?: JoinFailure(title = "Connecting stopped", detail = problemOf(error))
            val (current, persistJob) =
                synchronized(stateLock) {
                    if (isCurrentLocked(host, activeAccount, job)) {
                        running.remove(host.key)
                        val shouldPersist = setStoppedLocked(host.key, host.serverId, failure)
                        true to if (shouldPersist) persistHeldLocked(host.serverId) else null
                    } else {
                        false to null
                    }
                }
            if (!current) return
            if (persistJob != null) persistJob.start() else clearHeldJob?.join()
        }
    }

    private suspend fun performJoin(
        host: AccountHostDescriptor,
        activeAccount: String,
        job: Job,
    ) {
        val ticketJson = fetchTicketOrFail(host)
        val askedMs = clockMs()
        val activeAfterTicket =
            synchronized(stateLock) {
                val ok = isCurrentLocked(host, activeAccount, job)
                if (ok) setJoinStateLocked(host.key, HostJoinState.Joining(dialingSinceMs = askedMs))
                ok
            }
        if (!activeAfterTicket) return
        val answer = dialJoinOrFail(host, ticketJson)
        if (!synchronized(stateLock) { isCurrentLocked(host, activeAccount, job) }) return
        handleJoinAnswer(host, answer, askedMs)
    }

    private fun isCurrentLocked(
        host: AccountHostDescriptor,
        activeAccount: String,
        job: Job,
    ): Boolean = accountsByServer[host.serverId] == activeAccount && running[host.key] === job

    private suspend fun fetchTicketOrFail(host: AccountHostDescriptor): String =
        try {
            fetchTicketFor?.invoke(host.serverId, host.key) ?: fetchTicketJson(host.key)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Throwable) {
            throw JoinFailedException(JoinFailure("Sikemux couldn't invite this phone", problemOf(error)))
        }

    private suspend fun dialJoinOrFail(
        host: AccountHostDescriptor,
        ticketJson: String,
    ): JoinAnswer {
        val store = identityStoreFor(host.serverId)
        val phoneName = store.deviceName()
        return try {
            store.whileJoining { it.join(core = host.key, ticket = ticketJson, name = phoneName, platform = "android") }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Throwable) {
            throw JoinFailedException(dialFailure(host.name, error))
        }
    }

    private suspend fun handleJoinAnswer(
        host: AccountHostDescriptor,
        answer: JoinAnswer,
        askedMs: Long,
    ) {
        when (answer) {
            is JoinAnswer.Denied -> {
                val timedOut = clockMs() - askedMs >= WAITS.APPROVAL_TIMEOUT_SECONDS * 1_000L
                val failure =
                    if (timedOut) {
                        val mins = WAITS.APPROVAL_TIMEOUT_SECONDS / 60L
                        JoinFailure("${host.name} did not answer", "Nobody allowed this phone within $mins minutes.")
                    } else {
                        JoinFailure(
                            title = "${host.name} said no",
                            detail = "Someone at ${host.name} turned this phone down.",
                            held = true,
                        )
                    }
                throw JoinFailedException(failure)
            }
            is JoinAnswer.Refused -> throw JoinFailedException(refusalFailure(host.name, answer.reason))
            is JoinAnswer.Allowed -> {
                val device =
                    PairedDevice(
                        core = host.key,
                        access = DeviceAccess.fromWire(answer.access),
                        pairedAt = clockMs(),
                        name = host.name,
                        serverId = host.serverId.value,
                    )
                hub.remember(device)
                hub.rejoined(host.key)
            }
        }
    }

    private fun clearServerStateLocked(serverId: ServerId): List<Job> {
        val ownedCores =
            buildSet {
                hostServers.forEach { (core, owner) -> if (owner == serverId) add(core) }
                hub.paired.value.devices.forEach { if (it.owningServerId == serverId) add(it.core) }
            }
        val updated = LinkedHashMap(_states.value)
        val jobs = ArrayList<Job>()
        for (core in ownedCores) {
            running.remove(core)?.let(jobs::add)
            hostServers.remove(core)
            updated.remove(core)
        }
        _states.value = updated
        return jobs
    }

    private fun bumpGenerationLocked(serverId: ServerId): Long {
        val next = (serverGenerations[serverId] ?: 0L) + 1L
        serverGenerations[serverId] = next
        return next
    }

    private fun resolveServerIdLocked(
        core: String,
        explicit: ServerId?,
    ): ServerId? =
        explicit
            ?: hostServers[core]
            ?: hub.device(core)?.owningServerId
            ?: accountsByServer.keys.singleOrNull()
            ?: ServerId.CLOUD.takeIf { it in accountsByServer }
            ?: accountsByServer.keys.firstOrNull()

    private fun setStoppedLocked(
        core: String,
        serverId: ServerId,
        failure: JoinFailure,
    ): Boolean {
        val wasHeld = (_states.value[core] as? HostJoinState.Stopped)?.failure?.held == true
        hostServers[core] = serverId
        setJoinStateLocked(core, HostJoinState.Stopped(failure))
        return failure.held || wasHeld
    }

    private fun setJoinStateLocked(
        core: String,
        next: HostJoinState?,
    ) {
        val updated = LinkedHashMap(_states.value)
        if (next == null) updated.remove(core) else updated[core] = next
        _states.value = updated
    }

    private fun persistHeldLocked(serverId: ServerId): Job? {
        val account = accountsByServer[serverId] ?: return null
        val heldForServer =
            _states.value.mapNotNull { (core, state) ->
                val failure = (state as? HostJoinState.Stopped)?.failure ?: return@mapNotNull null
                if (failure.held && hostServers[core] == serverId) core to failure else null
            }.toMap()
        return heldStore.enqueueWrite(serverId, account, heldForServer)
    }

    private class JoinFailedException(val failure: JoinFailure) : Exception(failure.title)

    companion object {
        const val ASKING_AFTER_MS = (WAITS.STEP_TIMEOUT_SECONDS + 1L) * 1_000L

        fun refusalFailure(
            host: String,
            reason: String,
        ): JoinFailure {
            val detail =
                when (reason) {
                    "signed_out" -> "$host is not signed in to Sikemux. Sign it in, then try again."
                    "wrong_account" ->
                        "$host is signed in to a different account. Sign it in to this one, then try again."
                    "revoked" -> "This phone was removed from your account. Sign in again."
                    "expired", "not_yet_valid" -> "Check the clock on $host and on this phone, then try again."
                    "unknown_key" -> "$host does not trust this Sikemux server. Update it, then try again."
                    else -> "It turned down the invitation ($reason). Try again."
                }
            return JoinFailure(title = "$host couldn't let this phone in", detail = detail)
        }

        private fun dialFailure(
            host: String,
            error: Throwable,
        ): JoinFailure =
            when (error) {
                is MobileException.Connection ->
                    JoinFailure("Can't reach $host", "It may be asleep, offline, or have remote access turned off.")
                is MobileException.Invalid -> JoinFailure("Sikemux's invitation didn't fit", error.detail)
                else -> JoinFailure("Connecting stopped", problemOf(error))
            }
    }
}

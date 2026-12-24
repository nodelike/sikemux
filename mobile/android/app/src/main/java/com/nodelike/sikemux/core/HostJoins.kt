package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import uniffi.sikemux_mobile.JoinAnswer
import uniffi.sikemux_mobile.MobileException
import java.io.File

@Immutable
@Serializable
data class JoinFailure(
    val title: String,
    val detail: String,
    val held: Boolean = false,
)

@Immutable
sealed interface HostJoinState {
    data class Joining(val dialingSinceMs: Long? = null) : HostJoinState

    data class Stopped(val failure: JoinFailure) : HostJoinState
}

@Immutable
data class AccountHostDescriptor(
    val key: String,
    val name: String,
    val serverId: ServerId = ServerId.CLOUD,
)

@Serializable
private data class HeldHostsRecord(
    val account: String,
    val hosts: Map<String, JoinFailure> = emptyMap(),
)

@Stable
class HostJoins(
    private val heldFile: File,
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
    private val _states = MutableStateFlow<Map<String, HostJoinState>>(emptyMap())
    val states: StateFlow<Map<String, HostJoinState>> = _states.asStateFlow()

    private val running = LinkedHashMap<String, Job>()
    private var accountId: String? = null
    private var accountsByServer: Map<ServerId, String> = emptyMap()

    suspend fun followAccount(nextAccountId: String?) {
        followAccounts(if (nextAccountId == null) emptyMap() else mapOf(ServerId.CLOUD to nextAccountId))
    }

    suspend fun followAccounts(nextAccounts: Map<ServerId, String>) {
        val combinedKey =
            nextAccounts.entries
                .sortedBy { it.key.value }
                .joinToString("|") { "${it.key.value}:${it.value}" }
                .ifEmpty { null }
        if (combinedKey == accountId && nextAccounts == accountsByServer) return
        running.values.forEach { it.cancel() }
        running.clear()
        accountsByServer = nextAccounts
        accountId = combinedKey
        if (combinedKey == null) {
            _states.value = emptyMap()
            return
        }
        val legacyKey = nextAccounts[ServerId.CLOUD].takeIf { nextAccounts.size == 1 }
        val held = readHeld(combinedKey, legacyKey)
        _states.value = held.mapValues { HostJoinState.Stopped(it.value) }
    }

    fun forgetServer(serverId: ServerId) {
        val toRemove =
            hub.paired.value.devices
                .filter { it.owningServerId == serverId }
                .map { it.core }
                .toSet()
        for (core in toRemove) {
            running.remove(core)?.cancel()
            setJoinState(core, null)
        }
    }

    fun joinNew(hosts: List<AccountHostDescriptor>) {
        if (accountsByServer.isEmpty() || !hub.paired.value.loaded) return
        val currentStates = _states.value
        for (host in hosts) {
            val eligible =
                accountsByServer.containsKey(host.serverId) &&
                    !currentStates.containsKey(host.key) &&
                    hub.device(host.key) == null
            if (eligible) startJoin(host)
        }
    }

    fun retry(host: AccountHostDescriptor) {
        if (running.containsKey(host.key)) return
        startJoin(host)
    }

    fun forgotHost(core: String) {
        running.remove(core)?.cancel()
        if (accountId == null) return
        setStopped(
            core,
            JoinFailure(
                title = "Forgotten on this phone",
                detail = "Try again to use it here.",
                held = true,
            ),
        )
    }

    private fun startJoin(host: AccountHostDescriptor) {
        val activeAccount = accountId ?: return
        setJoinState(host.key, HostJoinState.Joining())
        running[host.key] =
            scope.launch(ioDispatcher) {
                try {
                    performJoin(host, activeAccount)
                    if (accountId != activeAccount) return@launch
                    running.remove(host.key)
                    setJoinState(host.key, null)
                    onJoinedHost(host.key)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (error: Throwable) {
                    if (accountId != activeAccount) return@launch
                    running.remove(host.key)
                    val failure =
                        (error as? JoinFailedException)?.failure
                            ?: JoinFailure(title = "Connecting stopped", detail = problemOf(error))
                    setStopped(host.key, failure)
                }
            }
    }

    private suspend fun performJoin(
        host: AccountHostDescriptor,
        activeAccount: String,
    ) {
        val ticketJson = fetchTicketOrFail(host)
        if (accountId != activeAccount) return
        val askedMs = clockMs()
        setJoinState(host.key, HostJoinState.Joining(dialingSinceMs = askedMs))
        val answer = dialJoinOrFail(host, ticketJson)
        handleJoinAnswer(host, answer, askedMs)
    }

    private suspend fun fetchTicketOrFail(host: AccountHostDescriptor): String =
        try {
            fetchTicketFor?.invoke(host.serverId, host.key) ?: fetchTicketJson(host.key)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Throwable) {
            throw JoinFailedException(
                JoinFailure(title = "Sikemux couldn't invite this phone", detail = problemOf(error)),
            )
        }

    private suspend fun dialJoinOrFail(
        host: AccountHostDescriptor,
        ticketJson: String,
    ): JoinAnswer {
        val store = identityStoreFor(host.serverId)
        val phoneName = store.deviceName()
        return try {
            store.whileJoining { device ->
                device.join(core = host.key, ticket = ticketJson, name = phoneName, platform = "android")
            }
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
                        val minutes = WAITS.APPROVAL_TIMEOUT_SECONDS / 60L
                        JoinFailure(
                            title = "${host.name} did not answer",
                            detail = "Nobody allowed this phone within $minutes minutes.",
                        )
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

    private fun setStopped(
        core: String,
        failure: JoinFailure,
    ) {
        setJoinState(core, HostJoinState.Stopped(failure))
        if (failure.held) persistHeld()
    }

    private fun setJoinState(
        core: String,
        next: HostJoinState?,
    ) {
        val updated = LinkedHashMap(_states.value)
        if (next == null) updated.remove(core) else updated[core] = next
        _states.value = updated
    }

    private suspend fun readHeld(
        account: String,
        legacyAccount: String? = null,
    ): Map<String, JoinFailure> =
        withContext(ioDispatcher) {
            if (!heldFile.exists()) return@withContext emptyMap()
            try {
                val parsed = WireJson.decodeFromString<HeldHostsRecord>(heldFile.readText(Charsets.UTF_8))
                if (parsed.account == account || (legacyAccount != null && parsed.account == legacyAccount)) {
                    parsed.hosts
                } else {
                    emptyMap()
                }
            } catch (_: Exception) {
                emptyMap()
            }
        }

    private fun persistHeld() {
        val activeAccount = accountId ?: return
        val held =
            _states.value.mapNotNull { (core, state) ->
                val failure = (state as? HostJoinState.Stopped)?.failure ?: return@mapNotNull null
                if (failure.held) core to failure else null
            }.toMap()
        scope.launch(ioDispatcher) {
            runCatching {
                val bytes =
                    WireJson.encodeToString(HeldHostsRecord(account = activeAccount, hosts = held))
                        .toByteArray(Charsets.UTF_8)
                writeAtomicBytes(heldFile, bytes)
            }
        }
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
                    JoinFailure(
                        title = "Can't reach $host",
                        detail = "It may be asleep, offline, or have remote access turned off.",
                    )
                is MobileException.Invalid ->
                    JoinFailure(title = "Sikemux's invitation didn't fit", detail = error.detail)
                else -> JoinFailure(title = "Connecting stopped", detail = problemOf(error))
            }
    }
}

package com.nodelike.sikemux.auth

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

// Reads the account's hosts into the signed-in state; only the newest read lands.
class HostReader internal constructor(
    private val api: AccountApi,
    private val scope: CoroutineScope,
    private val state: MutableStateFlow<AccountState>,
) {
    private var generation = 0

    fun read() {
        val mine = ++generation
        scope.launch {
            val read =
                try {
                    AccountHosts(api.hosts(), loaded = true)
                } catch (problem: AccountProblem) {
                    AccountHosts(problem = problemText(problem))
                }
            if (mine != generation) return@launch
            state.update { current ->
                if (current is AccountState.SignedIn) {
                    val kept = current.hosts.copy(problem = read.problem, retrying = false)
                    current.copy(hosts = if (read.loaded) read else kept)
                } else {
                    current
                }
            }
        }
    }

    fun retry() {
        val hosts = (state.value as? AccountState.SignedIn)?.hosts ?: return
        if (hosts.loaded && hosts.problem == null) return
        state.update { if (it is AccountState.SignedIn) it.copy(hosts = it.hosts.copy(retrying = true)) else it }
        read()
    }
}

package com.nodelike.sikemux.auth

sealed interface HostSignInStep {
    data object Enter : HostSignInStep

    data class Check(
        val code: String,
        val host: PendingHost,
    ) : HostSignInStep

    data class Done(
        val name: String,
        val added: Boolean,
    ) : HostSignInStep
}

// A host with no browser signs in with the code `sikemux login` shows there. The person checks when and where
// the host asked from, then adds it after proving it is them.
class HostSignInRequest(
    private val store: AccountStore,
) {
    val recent = RecentSignIn(store, ELSEWHERE)

    suspend fun look(typed: String): HostSignInStep {
        val code = codeOf(typed)
        if (code.isEmpty()) throw AccountProblem(null, null, "Enter the code the computer shows.")
        return HostSignInStep.Check(code, store.api.pendingHost(code))
    }

    suspend fun add(check: HostSignInStep.Check): HostSignInStep {
        recent.run {
            store.token(fresh = true)
            store.api.approveHost(check.code)
        }
        store.hosts.read()
        return HostSignInStep.Done(check.host.name, added = true)
    }

    suspend fun refuse(check: HostSignInStep.Check): HostSignInStep {
        store.api.refuseHost(check.code)
        return HostSignInStep.Done(check.host.name, added = false)
    }

    companion object {
        const val ELSEWHERE = "Add it at app.sikemux.com/host."

        fun codeOf(typed: String): String = typed.uppercase().filter { it in 'A'..'Z' || it in '0'..'9' || it == '-' }
    }
}

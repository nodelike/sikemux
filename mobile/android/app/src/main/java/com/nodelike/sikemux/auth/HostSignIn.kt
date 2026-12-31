package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.ServerId
import java.net.URI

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
    elsewhere: String = ELSEWHERE,
    reverifyOidc: (suspend () -> Unit)? = null,
) {
    val recent = RecentSignIn(store, elsewhere, reverifyOidc)

    suspend fun look(typed: String): HostSignInStep {
        val code = codeOf(typed)
        if (code.isEmpty()) throw AccountProblem(null, null, "Enter the code the host shows.")
        return HostSignInStep.Check(code, store.api.pendingHost(code))
    }

    suspend fun add(check: HostSignInStep.Check): HostSignInStep {
        recent.run {
            if (store.config.authMode != AuthMode.Oidc) {
                store.token(fresh = true)
            }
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

        fun elsewhereFor(plane: ServerPlane): String {
            val baseOrigin =
                if (plane.serverId.isCloud) {
                    plane.authConfig.appOrigin?.let(ServerId::canonicalOrigin) ?: CLOUD_APP_ORIGIN
                } else {
                    plane.authConfig.appOrigin?.let(ServerId::canonicalOrigin) ?: plane.origin
                }
            return "Add it at ${hostLabel(baseOrigin)}/host."
        }

        private fun hostLabel(origin: String): String {
            val uri = runCatching { URI(origin) }.getOrNull()
            val host = uri?.host?.takeIf { it.isNotBlank() } ?: return origin
            return if (uri.port > 0) "$host:${uri.port}" else host
        }

        private const val CLOUD_APP_ORIGIN = "https://app.sikemux.com"

        fun codeOf(typed: String): String = typed.uppercase().filter { it in 'A'..'Z' || it in '0'..'9' || it == '-' }
    }
}

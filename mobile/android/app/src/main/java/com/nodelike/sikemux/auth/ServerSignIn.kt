package com.nodelike.sikemux.auth

import android.app.Activity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.remember
import com.nodelike.sikemux.core.DiscoveredServer
import com.nodelike.sikemux.core.ServerDiscoveryException
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.design.LocalToast
import com.nodelike.sikemux.design.ToastState
import com.nodelike.sikemux.haptics.HapticEngine
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext

/** Signing in to servers and trying them again, and what the person is told about how it went. */
@Stable
class ServerSignIn(
    private val servers: Servers,
    private val toast: ToastState,
    private val haptics: HapticEngine,
) {
    suspend fun find(urlOrEmail: String): DiscoveredServer =
        try {
            servers.find(urlOrEmail)
        } catch (error: ServerDiscoveryException) {
            throw AccountProblem(error.statusCode, "server_not_found", error.message, cause = error)
        }

    // Signing in can close the very screen that asked for it, and the person still hears how it went.
    private suspend fun lasting(work: suspend () -> Unit) = withContext(NonCancellable) { work() }

    suspend fun join(
        found: DiscoveredServer,
        activity: Activity,
    ) = lasting {
        val known = servers.all.value.any { it.id == found.serverId && !it.isCloud }
        val others = servers.all.value.othersSignedIn(besides = found.serverId)
        servers.signIn(found, activity)
        haptics.askApprove()
        toast.show(
            if (known || others.isEmpty()) {
                "Signed in to ${found.name}"
            } else {
                "${found.name} added. ${others.joinedNames()} kept running."
            },
        )
    }

    suspend fun again(
        server: ServerSummary,
        activity: Activity,
    ) = lasting {
        var problem: String? = null
        if (attempt({ problem = it }) { servers.signInAgain(server.id, activity) }) {
            haptics.askApprove()
            toast.show("Signed in to ${server.displayName}")
        } else {
            problem?.let {
                haptics.errorReject()
                toast.show(it, done = false)
            }
        }
    }

    suspend fun retry(server: ServerSummary) {
        if (servers.retry(server.id) != ServerReach.Unreachable) return
        val back = if (server.isCloud) "your connection" else "the VPN"
        toast.show("Still offline. It reconnects when $back is back.", done = false)
    }

    /** Null once signed out, else why the server could not be told. */
    suspend fun leave(
        server: ServerSummary,
        anyway: Boolean,
    ): String? {
        var refusal: String? = null
        lasting {
            if (anyway) servers.signOutAnyway(server.id) else refusal = servers.signOut(server.id)
            if (refusal == null) toast.show("Signed out of ${server.displayName}")
        }
        return refusal
    }

    suspend fun remove(server: ServerSummary) =
        lasting {
            servers.remove(server.id)
            toast.show("${server.displayName} removed")
        }

    /** Whether the person already has a working session on a server, said out loud when they do. */
    fun alreadyIn(id: ServerId): Boolean {
        val server = servers.all.value.firstOrNull { it.id == id && it.isSignedIn } ?: return false
        toast.show(alreadySignedInTo(server.displayName))
        return true
    }
}

internal fun alreadySignedInTo(name: String) = "You're already signed in to $name"

@Composable
fun rememberServerSignIn(servers: Servers): ServerSignIn {
    val toast = LocalToast.current
    val haptics = LocalHaptics.current
    return remember(servers, toast, haptics) { ServerSignIn(servers, toast, haptics) }
}

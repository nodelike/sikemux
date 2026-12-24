package com.nodelike.sikemux.auth

import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.vector.ImageVector
import com.nodelike.sikemux.core.AuthConfig
import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.DiscoveredServer
import com.nodelike.sikemux.core.OidcProviderKind
import com.nodelike.sikemux.design.BrandMarks
import java.net.URI

/** How a server is doing, as the person needs to know it. */
enum class ServerReach { Connected, Connecting, Unreachable, AuthExpired, PendingApproval, SignedOut }

val ServerSummary.reach: ServerReach
    get() =
        when (val state = accountState) {
            AccountState.Loading, is AccountState.Confirming -> ServerReach.Connecting
            is AccountState.SignedOut, is AccountState.Farewell -> ServerReach.SignedOut
            // Sikemux Cloud asks something before it lets the person in, and its sign-in screen holds the question.
            is AccountState.Folding, is AccountState.Deleted, is AccountState.Expired -> ServerReach.AuthExpired
            is AccountState.SignedIn -> reachOf(state)
        }

private fun reachOf(state: AccountState.SignedIn): ServerReach =
    when (state.registration) {
        Registration.Registering -> ServerReach.Connecting
        is Registration.PendingApproval -> ServerReach.PendingApproval
        is Registration.Failed -> ServerReach.Unreachable
        Registration.Registered ->
            when {
                state.hosts.retrying -> ServerReach.Connecting
                state.hosts.problem != null -> ServerReach.Unreachable
                state.hosts.loaded -> ServerReach.Connected
                else -> ServerReach.Connecting
            }
    }

/** Only an admin or the person themselves can put it right, so waiting is no use. */
val ServerSummary.needsSomeone: Boolean
    get() = reach == ServerReach.AuthExpired || reach == ServerReach.PendingApproval

val ServerSummary.isSignedIn: Boolean
    get() = accountState is AccountState.SignedIn

val ServerSummary.hosts: AccountHosts
    get() = signedInHostsOf(accountState)

/** The address as people read it: no scheme, and the port only when it has one of its own. */
val ServerSummary.host: String
    get() = hostOf(origin)

val DiscoveredServer.host: String
    get() = hostOf(origin)

val DiscoveredServer.name: String
    get() = config.displayName(origin)

internal fun hostOf(origin: String): String = runCatching { URI(origin).authority }.getOrNull() ?: origin

fun ServerSummary.statusLine(orgs: Int): String =
    when (reach) {
        ServerReach.Connected ->
            listOfNotNull("Connected", counted(orgs, "org"), counted(hostCount, "host")).joinToString(" · ")
        ServerReach.Connecting -> "Connecting…"
        ServerReach.Unreachable -> refusal ?: "Offline · ${if (isCloud) "check your connection" else "connect VPN"}"
        ServerReach.AuthExpired -> "Sign-in expired"
        ServerReach.PendingApproval -> "Waiting for an admin to approve you"
        ServerReach.SignedOut -> "Signed out"
    }

/** What a server that answered and said no had to say, which a hint about the network would hide. */
val ServerSummary.refusal: String?
    get() = (registration as? Registration.Failed)?.takeIf { !it.retrying }?.problem

private fun counted(
    count: Int,
    noun: String,
): String? = if (count == 0) null else "$count $noun${if (count == 1) "" else "s"}"

/** How a server signs people in. The mark is null when Sikemux has no logo for it. */
@Immutable
data class ServerProvider(
    val name: String,
    val mark: ImageVector?,
)

/** Null when the server does not sign people in by itself, or its sign-in isn't set up. */
val AuthConfig.signInProvider: ServerProvider?
    get() {
        val oidc = oidc?.takeIf { effectiveAuthMode == AuthMode.Oidc } ?: return null
        return when (oidc.providerKind) {
            OidcProviderKind.Microsoft -> ServerProvider("Microsoft", BrandMarks.microsoft)
            OidcProviderKind.Google -> ServerProvider("Google", BrandMarks.google)
            OidcProviderKind.Okta -> ServerProvider("Okta", null)
            else -> ServerProvider(oidc.label.trim().ifEmpty { "SSO" }, null)
        }
    }

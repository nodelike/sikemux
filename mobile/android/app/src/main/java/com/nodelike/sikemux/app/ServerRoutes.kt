package com.nodelike.sikemux.app

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.ServerInviteSheet
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.anySignedIn
import com.nodelike.sikemux.auth.rememberServerSignIn
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.ServerInvite
import com.nodelike.sikemux.core.SharedOrg
import com.nodelike.sikemux.core.orgsByServer
import com.nodelike.sikemux.settings.ServersScreen
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged

/** Asks about a server someone was sent a link to, over whatever is on screen once the app is open. */
@Composable
internal fun ServerInviteHost(
    servers: List<ServerSummary>,
    showcaseMode: Boolean,
    container: AppContainer,
) {
    val lock by container.lockStore.state.collectAsState()
    val pending by container.serverRegistry.pendingInvite.collectAsState()
    val signIn = rememberServerSignIn(container.servers)
    var asking by remember { mutableStateOf<ServerInvite?>(null) }
    val settled =
        servers.none { it.accountState == AccountState.Loading || it.accountState is AccountState.Confirming }
    val open = showcaseMode || lock.isOpen || !servers.anySignedIn()

    LaunchedEffect(pending, settled, open) {
        val invite = pending?.takeIf { settled && open } ?: return@LaunchedEffect
        container.serverRegistry.dismissPendingInvite()
        when {
            signIn.alreadyIn(invite.serverId) -> asking = null
            invite.serverId.isCloud -> container.router.push(Route.SignIn())
            else -> asking = invite
        }
    }
    asking?.takeIf { open }?.let { invite ->
        key(invite) {
            ServerInviteSheet(
                servers = container.servers,
                invite = invite,
                onCloudSignIn = { container.router.push(Route.SignIn()) },
                onClose = { asking = null },
            )
        }
    }
}

@Composable
internal fun ServersRoute(
    container: AppContainer,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    ServersScreen(
        servers = container.servers,
        orgs = rememberOrgsByServer(container.hub),
        onCloudSignIn = { email -> container.router.push(Route.SignIn(email)) },
        onOpenUrl = { url -> openExternalUrl(context, url) },
        onBack = onBack,
    )
}

// Hosts report many times a second while agents run, and which orgs they hold hardly ever changes.
@Composable
private fun rememberOrgsByServer(hub: Hub): Map<ServerId, List<SharedOrg>> {
    val orgs =
        remember(hub) {
            combine(hub.paired, hub.snapshots) { paired, snapshots -> orgsByServer(paired.devices, snapshots) }
                .distinctUntilChanged()
        }
    val initial = remember(hub) { orgsByServer(hub.paired.value.devices, hub.snapshots.value) }
    return orgs.collectAsState(initial).value
}

package com.nodelike.sikemux.auth

import android.app.Activity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DiscoveredServer
import com.nodelike.sikemux.core.ServerDiscoveryException
import com.nodelike.sikemux.core.ServerInvite
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.LogoTile
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

/**
 * What a server's link would add, asked once the server itself has answered. Nothing is added before the person says so,
 * and the name shown is the server's own rather than anything the link says.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ServerInviteSheet(
    servers: Servers,
    invite: ServerInvite,
    onCloudSignIn: () -> Unit,
    onClose: () -> Unit,
) {
    val signIn = rememberServerSignIn(servers)
    var found by remember { mutableStateOf<DiscoveredServer?>(null) }
    var failure by remember { mutableStateOf<ServerDiscoveryException?>(null) }
    var busy by remember { mutableStateOf(false) }
    var reading by remember { mutableIntStateOf(0) }
    LaunchedEffect(reading) {
        try {
            val server = servers.find(invite.origin)
            // The address can turn out to be another name for a server the phone knows.
            when {
                signIn.alreadyIn(server.serverId) -> onClose()
                server.serverId.isCloud -> {
                    onClose()
                    onCloudSignIn()
                }
                else -> found = server
            }
        } catch (error: ServerDiscoveryException) {
            failure = error
        }
    }
    SikemuxSheet(onDismissRequest = { if (!busy) onClose() }) {
        val server = found
        val problem = failure
        Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3)) {
            when {
                server != null -> Trust(server, signIn, busy, { busy = it }, onClose)
                problem != null ->
                    NoAnswer(
                        host = hostOf(invite.origin),
                        refusal = problem.message.takeIf { problem.refused },
                        onRetry = {
                            failure = null
                            reading += 1
                        },
                        onClose = onClose,
                    )
                else -> Reading(hostOf(invite.origin))
            }
        }
    }
}

@Composable
private fun Reading(host: String) {
    val palette = SikemuxTheme.palette
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3h, Alignment.CenterVertically),
        modifier = Modifier.fillMaxWidth().heightIn(min = 150.dp).semantics(mergeDescendants = true) {},
    ) {
        CircularProgressIndicator(color = palette.secondary, strokeWidth = 2.dp)
        Text("Looking up $host", style = SikemuxTheme.typography.ui(14f), color = palette.secondary)
    }
}

@Composable
private fun NoAnswer(
    host: String,
    refusal: String?,
    onRetry: () -> Unit,
    onClose: () -> Unit,
) {
    val haptics = LocalHaptics.current
    LaunchedEffect(Unit) { haptics.errorReject() }
    SheetHeading(
        title = if (refusal == null) "Can't reach $host" else "Can't connect to $host",
        detail = refusal ?: "Connect your VPN, then try again.",
    ) { IconTile(PhoneIcons.Unlink) }
    ActionButton(title = "Try again", onClick = onRetry, kind = ButtonKind.Primary, roomy = true)
    WordButton("Cancel", onClose)
}

@Composable
private fun Trust(
    server: DiscoveredServer,
    signIn: ServerSignIn,
    busy: Boolean,
    onBusy: (Boolean) -> Unit,
    onClose: () -> Unit,
) {
    val activity = LocalContext.current.activity()
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var problem by remember { mutableStateOf<String?>(null) }

    fun join(activity: Activity) {
        haptics.select()
        problem = null
        onBusy(true)
        scope.launch {
            val joined = attempt({ problem = it }) { signIn.join(server, activity) }
            onBusy(false)
            when {
                joined -> onClose()
                problem != null -> haptics.errorReject()
            }
        }
    }

    SheetHeading("Connect to ${server.name}?", "Adds ${server.name}'s own Sikemux server") {
        LogoTile(server.name, server.config.iconUrl, 48.dp)
    }
    VerifiedHost(server.host)
    val provider = server.config.signInProvider
    if (provider == null) {
        NoSignInLine()
    } else {
        ServerFact {
            ProviderMark(provider, 16.dp)
            Text(
                "Signs in with ${provider.name}",
                style = SikemuxTheme.typography.ui(14.5f),
                color = SikemuxTheme.palette.ink,
            )
        }
        problem?.let { ProblemLine(it, centred = true) }
        ActionButton(
            title = "Continue to ${server.name}",
            onClick = { activity?.let(::join) },
            kind = ButtonKind.Primary,
            busy = busy,
            roomy = true,
        )
    }
    WordButton("Cancel", onClose, enabled = !busy)
}

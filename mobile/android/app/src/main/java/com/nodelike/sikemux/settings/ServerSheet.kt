package com.nodelike.sikemux.settings

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.auth.OrgTile
import com.nodelike.sikemux.auth.ProblemLine
import com.nodelike.sikemux.auth.ProviderMark
import com.nodelike.sikemux.auth.ServerLogo
import com.nodelike.sikemux.auth.ServerReach
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.Servers
import com.nodelike.sikemux.auth.SheetHeading
import com.nodelike.sikemux.auth.WordButton
import com.nodelike.sikemux.auth.host
import com.nodelike.sikemux.auth.hosts
import com.nodelike.sikemux.auth.isSignedIn
import com.nodelike.sikemux.auth.joinedNames
import com.nodelike.sikemux.auth.othersStay
import com.nodelike.sikemux.auth.reach
import com.nodelike.sikemux.auth.rememberServerSignIn
import com.nodelike.sikemux.auth.signInProvider
import com.nodelike.sikemux.core.SharedOrg
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.LocalToast
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

private const val CLOUD_CONSOLE = "https://app.sikemux.com"

private enum class ServerStep { About, SigningOut, Removing }

/**
 * One server: the orgs, sign-in and hosts it holds, and what can be done about it. Leaving or removing it asks first,
 * in the same sheet.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ServerSheet(
    server: ServerSummary,
    servers: Servers,
    orgs: List<SharedOrg>,
    onSignIn: () -> Unit,
    onRetry: () -> Unit,
    onOpenUrl: (String) -> Unit,
    onClose: () -> Unit,
) {
    var step by remember(server.id) { mutableStateOf(ServerStep.About) }
    SikemuxSheet(onDismissRequest = onClose) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3h),
            modifier = Modifier.verticalScroll(rememberScrollState()),
        ) {
            when (step) {
                ServerStep.About -> {
                    ServerAbout(server, orgs)
                    ServerActions(
                        server = server,
                        servers = servers,
                        onSignIn = onSignIn,
                        onRetry = onRetry,
                        onOpenUrl = onOpenUrl,
                        onClose = onClose,
                        onStep = { step = it },
                    )
                }
                ServerStep.SigningOut -> SignOutOfServer(server, servers, onClose)
                ServerStep.Removing -> RemoveServer(server, servers, onClose)
            }
        }
    }
}

@Composable
private fun ServerAbout(
    server: ServerSummary,
    orgs: List<SharedOrg>,
) {
    val palette = SikemuxTheme.palette
    val reach = server.reach
    SheetHeading(server.displayName, server.host, mono = true) { ServerLogo(server, 48.dp) }
    if (reach != ServerReach.Connected) ServerStatusLine(server, orgs.size)
    if (reach == ServerReach.Unreachable && !server.isCloud) {
        Text(
            "${server.displayName} can't be reached from this network. Connect its VPN and it comes back by itself.",
            style = SikemuxTheme.typography.ui(14f),
            color = palette.secondary,
        )
    }
    val hosts = server.hosts.hosts.map { it.name?.takeIf(String::isNotBlank) ?: it.key.take(8) }
    val provider = server.authConfig.signInProvider?.takeIf { !server.isCloud }
    InsetCard {
        orgs.forEach { org ->
            Fact {
                OrgTile(org, ownServer = server.takeIf { !it.isCloud && orgs.size == 1 }, size = 18.dp)
                FactText(org.name, weight = FontWeight.Medium, modifier = Modifier.weight(1f))
                if (reach == ServerReach.Connected) {
                    ReachMark(reach)
                    Text("Active", style = SikemuxTheme.typography.ui(14.5f), color = palette.secondary)
                }
            }
            InsetDivider(insetStart = 0.dp)
        }
        provider?.let {
            Fact {
                FactKey("Sign-in")
                ProviderMark(it, 15.dp)
                FactText(it.name)
            }
            InsetDivider(insetStart = 0.dp)
        }
        Fact {
            FactKey("Hosts")
            if (hosts.isEmpty()) {
                Text("None yet", style = SikemuxTheme.typography.ui(14.5f), color = palette.tertiary)
            } else {
                FactText(hosts.joinedNames(), lines = 2)
            }
        }
    }
}

@Composable
private fun Fact(content: @Composable RowScope.() -> Unit) =
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(9.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 42.dp)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s2)
                .semantics(mergeDescendants = true) {},
        content = content,
    )

@Composable
private fun FactKey(text: String) =
    Text(
        text,
        style = SikemuxTheme.typography.ui(14.5f),
        color = SikemuxTheme.palette.tertiary,
        modifier = Modifier.width(70.dp),
    )

@Composable
private fun FactText(
    text: String,
    modifier: Modifier = Modifier,
    weight: FontWeight = FontWeight.Normal,
    lines: Int = 1,
) = Text(
    text,
    style = SikemuxTheme.typography.ui(14.5f, weight),
    color = SikemuxTheme.palette.ink,
    maxLines = lines,
    overflow = TextOverflow.Ellipsis,
    modifier = modifier,
)

@Composable
private fun ServerActions(
    server: ServerSummary,
    servers: Servers,
    onSignIn: () -> Unit,
    onRetry: () -> Unit,
    onOpenUrl: (String) -> Unit,
    onClose: () -> Unit,
    onStep: (ServerStep) -> Unit,
) {
    val context = LocalContext.current
    val haptics = LocalHaptics.current
    val toast = LocalToast.current
    val scope = rememberCoroutineScope()
    val reach = server.reach
    val signedOut = reach == ServerReach.AuthExpired || reach == ServerReach.SignedOut
    val unreachable = reach == ServerReach.Unreachable
    Column {
        if (signedOut && !server.isCloud) {
            SheetAction(PhoneIcons.Key, "Sign in again") {
                onClose()
                onSignIn()
            }
            Hairline()
        }
        if (unreachable) {
            SheetAction(PhoneIcons.Refresh, "Retry") {
                onClose()
                onRetry()
            }
            Hairline()
        }
        SheetAction(PhoneIcons.External, "Open web console") {
            haptics.select()
            onOpenUrl(if (server.isCloud) CLOUD_CONSOLE else server.authConfig.appOrigin ?: server.origin)
        }
        Hairline()
        SheetAction(PhoneIcons.Copy, "Copy device key") {
            scope.launch {
                copyDeviceKey(context, servers.deviceKey(server.id))
                haptics.copy()
                onClose()
                toast.show("Device key copied")
            }
        }
        if (server.isSignedIn) {
            Hairline()
            SheetAction(PhoneIcons.LogOut, "Sign out of ${server.displayName}", danger = true) {
                haptics.select()
                onStep(ServerStep.SigningOut)
            }
        }
        if (!server.isCloud && (signedOut || unreachable)) {
            Hairline()
            SheetAction(PhoneIcons.Trash, "Remove ${server.displayName}", danger = true) {
                haptics.select()
                onStep(ServerStep.Removing)
            }
        }
    }
}

private fun copyDeviceKey(
    context: Context,
    key: String,
) {
    val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
    clipboard.setPrimaryClip(ClipData.newPlainText("Device key", key))
}

@Composable
private fun SheetAction(
    icon: ImageVector,
    title: String,
    danger: Boolean = false,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3h),
        modifier =
            Modifier
                .fillMaxWidth()
                .clickable(role = Role.Button, onClick = onClick)
                .heightIn(min = 52.dp)
                .padding(horizontal = SikemuxSpace.s1h),
    ) {
        BrandMark(icon, size = 19.dp, tint = if (danger) palette.danger else palette.secondary)
        Text(
            title,
            style = SikemuxTheme.typography.ui(16f),
            color = if (danger) palette.danger else palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun SignOutOfServer(
    server: ServerSummary,
    servers: Servers,
    onClose: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val signIn = rememberServerSignIn(servers)
    val scope = rememberCoroutineScope()
    val all by servers.all.collectAsState()
    var busy by remember { mutableStateOf(false) }
    // Why the server could not take this phone off, when it could not.
    var refusal by remember { mutableStateOf<String?>(null) }
    // Signing out can take the server away while this is still on screen.
    val detail =
        remember { all.othersStay(besides = server.id) ?: "You'll need to sign in again to see its hosts." }

    SheetHeading("Sign out of ${server.displayName}?", detail) { ServerLogo(server, 48.dp) }
    refusal?.let {
        ProblemLine(it)
        Text(
            "This phone stays on your account there until the server hears of it.",
            style = SikemuxTheme.typography.meta,
            color = SikemuxTheme.palette.tertiary,
        )
    }
    ActionButton(
        title = if (refusal == null) "Sign out" else "Sign out anyway",
        kind = ButtonKind.Danger,
        busy = busy,
        roomy = true,
        onClick = {
            haptics.select()
            busy = true
            scope.launch {
                refusal = signIn.leave(server, anyway = refusal != null)
                busy = false
                if (refusal == null) onClose() else haptics.errorReject()
            }
        },
    )
    WordButton("Cancel", onClose, enabled = !busy)
}

@Composable
private fun RemoveServer(
    server: ServerSummary,
    servers: Servers,
    onClose: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val signIn = rememberServerSignIn(servers)
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    SheetHeading(
        "Remove ${server.displayName}?",
        "Its orgs and hosts leave this phone. Nothing on the server changes.",
    ) { ServerLogo(server, 48.dp) }
    ActionButton(
        title = "Remove",
        kind = ButtonKind.Danger,
        busy = busy,
        roomy = true,
        onClick = {
            haptics.select()
            busy = true
            scope.launch {
                signIn.remove(server)
                onClose()
            }
        },
    )
    WordButton("Cancel", onClose, enabled = !busy)
}

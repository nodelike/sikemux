package com.nodelike.sikemux.settings

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.EaseOut
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.auth.ServerLogo
import com.nodelike.sikemux.auth.ServerReach
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.Servers
import com.nodelike.sikemux.auth.activity
import com.nodelike.sikemux.auth.listed
import com.nodelike.sikemux.auth.reach
import com.nodelike.sikemux.auth.rememberServerSignIn
import com.nodelike.sikemux.auth.statusLine
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.SharedOrg
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val FLASH_HOLD_MS = 400L
private const val FLASH_FADE_MS = 1_800

/** Every server this phone is signed in to, how each is doing, and a way to add another. */
@Composable
fun ServersScreen(
    servers: Servers,
    orgs: Map<ServerId, List<SharedOrg>>,
    onCloudSignIn: (email: String) -> Unit,
    onOpenUrl: (String) -> Unit,
    onBack: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val activity = LocalContext.current.activity()
    val scope = rememberCoroutineScope()
    val signIn = rememberServerSignIn(servers)
    val all by servers.all.collectAsState()
    val listed = remember(all) { all.listed() }
    var busy by remember { mutableStateOf(emptySet<ServerId>()) }
    var opened by remember { mutableStateOf<ServerId?>(null) }
    var adding by remember { mutableStateOf(false) }
    var fresh by remember { mutableStateOf<ServerId?>(null) }

    fun work(
        server: ServerSummary,
        job: suspend () -> Unit,
    ) {
        if (server.id in busy) return
        haptics.select()
        busy += server.id
        scope.launch {
            try {
                job()
            } finally {
                busy -= server.id
            }
        }
    }

    fun signInAgain(server: ServerSummary) {
        when {
            server.isCloud -> onCloudSignIn("")
            activity != null -> work(server) { signIn.again(server, activity) }
        }
    }

    fun retry(server: ServerSummary) = work(server) { signIn.retry(server) }

    Column(
        modifier = Modifier.fillMaxSize().background(palette.ground).statusBarsPadding().navigationBarsPadding(),
    ) {
        ServersHeader(onBack)
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            modifier =
                Modifier
                    .weight(1f)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2h),
        ) {
            if (listed.isNotEmpty()) {
                InsetCard {
                    listed.forEachIndexed { index, server ->
                        if (index > 0) InsetDivider(insetStart = 67.dp)
                        ServerRow(
                            server = server,
                            orgs = orgs[server.id].orEmpty().size,
                            busy = server.id in busy,
                            fresh = server.id == fresh,
                            onOpen = {
                                haptics.select()
                                opened = server.id
                            },
                            onRetry = { retry(server) },
                            onSignIn = { signInAgain(server) },
                        )
                    }
                }
            }
            AddServerRow {
                haptics.select()
                adding = true
            }
            Text(
                "Each server keeps its own orgs, hosts and sign-in. They all stay live together.",
                style = SikemuxTheme.typography.meta,
                color = palette.tertiary,
                textAlign = TextAlign.Center,
                modifier = Modifier.fillMaxWidth().padding(start = 30.dp, end = 30.dp, top = SikemuxSpace.s1),
            )
        }
    }

    LaunchedEffect(listed) { if (listed.none { it.id == opened }) opened = null }
    listed.firstOrNull { it.id == opened }?.let { server ->
        ServerSheet(
            server = server,
            servers = servers,
            orgs = orgs[server.id].orEmpty(),
            onSignIn = { signInAgain(server) },
            onRetry = { retry(server) },
            onOpenUrl = onOpenUrl,
            onClose = { opened = null },
        )
    }
    if (adding) {
        AddServerSheet(
            servers = servers,
            onCloud = {
                adding = false
                onCloudSignIn(it)
            },
            onJoined = {
                adding = false
                fresh = it
            },
            onClose = { adding = false },
        )
    }
}

@Composable
private fun ServersHeader(onBack: () -> Unit) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
    ) {
        IconActionButton(onClick = onBack, contentDescription = "Back", tint = palette.ink) {
            BrandMark(vector = PhoneIcons.Back, size = 20.dp, tint = palette.ink)
        }
        Text(
            "Servers",
            style = SikemuxTheme.typography.heading,
            color = palette.ink,
            modifier = Modifier.weight(1f).semantics { heading() },
        )
    }
}

@Composable
private fun ServerRow(
    server: ServerSummary,
    orgs: Int,
    busy: Boolean,
    fresh: Boolean,
    onOpen: () -> Unit,
    onRetry: () -> Unit,
    onSignIn: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val reach = server.reach
    val flash = rememberFlash(fresh)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier =
            Modifier
                .fillMaxWidth()
                .drawBehind { drawRect(palette.accentSoft, alpha = flash.value) }
                .heightIn(min = 68.dp)
                .padding(end = SikemuxSpace.s1),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(13.dp),
            modifier =
                Modifier
                    .weight(1f)
                    .clickable(role = Role.Button, onClick = onOpen)
                    .padding(start = SikemuxSpace.s3h, top = SikemuxSpace.s3, bottom = SikemuxSpace.s3),
        ) {
            ServerLogo(server, 40.dp)
            Column(verticalArrangement = Arrangement.spacedBy(3.dp), modifier = Modifier.weight(1f)) {
                Text(
                    server.displayName,
                    style = SikemuxTheme.typography.ui(16f, FontWeight.Medium).copy(letterSpacing = (-0.25).sp),
                    color = if (reach == ServerReach.Connected) palette.ink else palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                ServerStatusLine(server, orgs, connecting = busy)
            }
        }
        when (reach) {
            ServerReach.Unreachable -> if (!busy) SikemuxChip(title = "Retry", onClick = onRetry)
            ServerReach.AuthExpired, ServerReach.SignedOut ->
                SikemuxChip(title = "Sign in", onClick = onSignIn, busy = busy)
            ServerReach.Connected, ServerReach.Connecting, ServerReach.PendingApproval -> Unit
        }
        IconActionButton(
            onClick = onOpen,
            contentDescription = "More about ${server.displayName}",
            tint = palette.secondary,
        ) {
            BrandMark(vector = PhoneIcons.More, size = 20.dp, tint = palette.secondary)
        }
    }
}

/** Lights a new server's row for a moment, so it is easy to find among the others. */
@Composable
private fun rememberFlash(fresh: Boolean): Animatable<Float, *> {
    val still = SikemuxTheme.reducedMotion
    val flash = remember { Animatable(0f) }
    LaunchedEffect(fresh) {
        if (!fresh || still) return@LaunchedEffect
        flash.snapTo(1f)
        delay(FLASH_HOLD_MS)
        flash.animateTo(0f, tween(FLASH_FADE_MS, easing = EaseOut))
    }
    return flash
}

/** How a server is doing: a mark and a few words. */
@Composable
internal fun ServerStatusLine(
    server: ServerSummary,
    orgs: Int,
    connecting: Boolean = false,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        ReachMark(if (connecting) ServerReach.Connecting else server.reach)
        Text(
            if (connecting) "Connecting…" else server.statusLine(orgs),
            style = SikemuxTheme.typography.meta,
            color = SikemuxTheme.palette.secondary,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
internal fun ReachMark(reach: ServerReach) {
    val palette = SikemuxTheme.palette
    Box(contentAlignment = Alignment.Center, modifier = Modifier.width(10.dp).clearAndSetSemantics {}) {
        when (reach) {
            ServerReach.Connected -> StatusDot(palette.live)
            ServerReach.Connecting ->
                CircularProgressIndicator(
                    color = palette.secondary,
                    strokeWidth = 1.5.dp,
                    modifier = Modifier.size(10.dp),
                )
            ServerReach.AuthExpired, ServerReach.PendingApproval -> StatusDot(palette.warn)
            ServerReach.Unreachable, ServerReach.SignedOut -> StatusDot(palette.inkFaint, size = 8.dp, hollow = true)
        }
    }
}

@Composable
private fun AddServerRow(onClick: () -> Unit) {
    val accent = SikemuxTheme.palette.accent
    InsetCard {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clickable(role = Role.Button, onClick = onClick)
                    .heightIn(min = 54.dp)
                    .padding(horizontal = SikemuxSpace.s3h),
        ) {
            BrandMark(vector = PhoneIcons.Plus, size = 18.dp, tint = accent)
            Text("Add server", style = SikemuxTheme.typography.ui(16f, FontWeight.Medium), color = accent)
        }
    }
}

package com.nodelike.sikemux.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.chat.composer.ConfigSheet
import com.nodelike.sikemux.chat.composer.NewChatKept
import com.nodelike.sikemux.chat.composer.NewChatParts
import com.nodelike.sikemux.chat.composer.NewChatScreen
import com.nodelike.sikemux.chat.composer.RouteOffers
import com.nodelike.sikemux.chat.composer.ownModels
import com.nodelike.sikemux.chat.composer.rememberNewChatState
import com.nodelike.sikemux.chat.transcript.AccountMoveRow
import com.nodelike.sikemux.chat.transcript.ActivityStatusLine
import com.nodelike.sikemux.chat.transcript.AgentMarkIcon
import com.nodelike.sikemux.chat.transcript.DoingLine
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.LastNewChatHostStore
import com.nodelike.sikemux.core.NewChatHostCandidate
import com.nodelike.sikemux.core.resolveDefaultNewChatCore
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.home.hostKindIcon

private data class NewChatHostMeta(
    val name: String,
    val icon: ImageVector,
    val online: Boolean,
    val connecting: Boolean,
)

private fun resolveHostMeta(
    core: String,
    hostOptions: List<NewChatHostOption>,
    snapshot: HostSnapshot,
    container: AppContainer,
): NewChatHostMeta {
    val option = hostOptions.firstOrNull { it.core == core }
    return NewChatHostMeta(
        name = option?.name ?: container.hub.device(core)?.displayName ?: "Host",
        icon = hostKindIcon(option?.hostKind ?: HostKind.LAPTOP),
        online = option?.showOnline ?: snapshot.isOpen,
        connecting = option?.connecting ?: false,
    )
}

@Composable
internal fun NewChatHostScreen(
    route: Route.NewChat,
    container: AppContainer,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    val lastHostStore = remember(context) { LastNewChatHostStore(context) }
    val paired by container.hub.paired.collectAsState()
    val snapshots by container.hub.snapshots.collectAsState()
    val phoneOffline by container.hub.phoneOffline.collectAsState()
    val servers by container.servers.all.collectAsState()
    val hostOptions =
        remember(paired.devices, snapshots, servers, phoneOffline) {
            buildNewChatHostOptions(paired.devices, snapshots, servers, phoneOffline)
        }
    val initialCore =
        remember(route.core, paired.devices) {
            resolveDefaultNewChatCore(
                selectedCore = route.core,
                lastUsedCore = lastHostStore.get(),
                hosts =
                    hostOptions.map {
                        NewChatHostCandidate(core = it.core, fullAccess = true, online = it.showOnline)
                    },
            ) ?: paired.devices.firstOrNull()?.core
        }
    var activeCore by rememberSaveable(route.core) { mutableStateOf(initialCore) }
    val core = activeCore
    if (core == null) {
        LaunchedEffect(Unit) { onBack() }
        return
    }
    NewChatHostContent(
        core = core,
        route = route,
        container = container,
        hostOptions = hostOptions,
        lastHostStore = lastHostStore,
        onSwitchCore = { activeCore = it },
        onBack = onBack,
    )
}

@Composable
private fun NewChatHostContent(
    core: String,
    route: Route.NewChat,
    container: AppContainer,
    hostOptions: List<NewChatHostOption>,
    lastHostStore: LastNewChatHostStore,
    onSwitchCore: (String) -> Unit,
    onBack: () -> Unit,
) {
    var hostSheetOpen by remember { mutableStateOf(false) }
    var attachOpen by remember { mutableStateOf(false) }
    var carried by remember { mutableStateOf<NewChatKept?>(null) }

    val watchedCores =
        remember(core, hostSheetOpen, hostOptions) {
            if (hostSheetOpen) (listOf(core) + hostOptions.map { it.core }).distinct() else listOf(core)
        }
    DisposableEffect(container.hub, watchedCores) {
        val watches = watchedCores.map { container.hub.watch(it) }
        onDispose { watches.forEach { it.close() } }
    }

    val live = remember(container.hub, core) { container.hub.live(core) }
    val snapshot by live.state.collectAsState()
    val hostMeta = resolveHostMeta(core, hostOptions, snapshot, container)
    val initialProjectId = if (core == route.core) route.projectId else null
    val state = rememberNewChatState(live = live, drafts = container.draftStore, projectId = initialProjectId)

    LaunchedEffect(core, route.launcherId) {
        if (core == route.core) {
            route.launcherId?.takeIf { it.isNotBlank() }?.let { state.launcherId = it }
        }
    }
    LaunchedEffect(state, carried) {
        val held = carried ?: return@LaunchedEffect
        state.putBack(held)
        carried = null
    }
    val parts = rememberNewChatParts(core, snapshot, hostMeta.name)

    HostScopedTheme(container, core) {
        NewChatScreen(
            live = live,
            hostName = hostMeta.name,
            hostIcon = hostMeta.icon,
            hostOnline = hostMeta.online,
            hostConnecting = hostMeta.connecting,
            state = state,
            parts = parts,
            hostFiles = container.hostFiles,
            onSessionCreated = { hostId, sessionId, first ->
                lastHostStore.set(hostId)
                container.router.holdFirstSend(hostId, sessionId, first)
                container.router.replaceTop(Route.Chat(core = hostId, agentId = sessionId))
            },
            onAttach = { attachOpen = true },
            onBack = onBack,
            onPickHost = if (hostOptions.size > 1) ({ hostSheetOpen = true }) else null,
        )

        NewChatHostSheets(
            state = state,
            hosts = hostOptions,
            selectedCore = core,
            hostSheetOpen = hostSheetOpen,
            attachOpen = attachOpen,
            onPickHost = { nextCore ->
                hostSheetOpen = false
                if (nextCore != core) {
                    if (state.written) {
                        carried = state.takeWritten()
                        state.keep()
                    }
                    lastHostStore.set(nextCore)
                    onSwitchCore(nextCore)
                }
            },
            onCloseHost = { hostSheetOpen = false },
            onCloseAttach = { attachOpen = false },
        )
    }
}

@Composable
private fun rememberNewChatParts(
    core: String,
    snapshot: HostSnapshot,
    hostName: String,
): NewChatParts =
    remember(core, snapshot.catalog, snapshot.view, hostName) {
        NewChatParts(
            mark = { provider, size -> AgentMarkIcon(provider = provider, chief = false, sizeDp = size.value) },
            modelSheet = { chatState, launcher, onDismiss ->
                ConfigSheet(
                    provider = launcher.provider,
                    catalog = snapshot.catalog,
                    model = chatState.picked(launcher.model)?.let(::ownModels),
                    effort = chatState.picked(launcher.effort),
                    speed = null,
                    onPick = { picker, value -> if (chatState.pick(launcher, picker.id, value)) onDismiss() },
                    onDismissRequest = onDismiss,
                    agents = snapshot.view?.workspace?.launchers.orEmpty().map { it.provider }.distinct(),
                    onAgent = { nextProvider -> chatState.pickAgent(snapshot.view?.workspace, nextProvider) },
                    hostName = hostName,
                    recent = launcher.recentModels.orEmpty(),
                    offers =
                        RouteOffers(chatState.routes, chatState.routed) {
                            chatState.route(it)
                            onDismiss()
                        },
                )
            },
            sending = { sending, _, step ->
                Column(
                    verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                    modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4),
                ) {
                    if (sending.text.isNotBlank()) {
                        Text(sending.text, style = SikemuxTheme.typography.body, color = SikemuxTheme.palette.ink)
                    }
                    ActivityStatusLine(DoingLine.of(step ?: "Starting chat"), sending.since)
                }
            },
            smartPick = { move, _ -> AccountMoveRow(move) },
        )
    }

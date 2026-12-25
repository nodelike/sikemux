package com.nodelike.sikemux.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.chat.composer.AgentLooks
import com.nodelike.sikemux.chat.composer.ComposerAttachments
import com.nodelike.sikemux.chat.composer.ConfigSheet
import com.nodelike.sikemux.chat.composer.ModelChip
import com.nodelike.sikemux.chat.composer.NewChatKept
import com.nodelike.sikemux.chat.composer.NewChatParts
import com.nodelike.sikemux.chat.composer.NewChatScreen
import com.nodelike.sikemux.chat.composer.NewChatState
import com.nodelike.sikemux.chat.composer.YoloToggle
import com.nodelike.sikemux.chat.composer.rememberNewChatState
import com.nodelike.sikemux.chat.composer.syncFromField
import com.nodelike.sikemux.chat.composer.syncSelection
import com.nodelike.sikemux.chat.transcript.AccountMoveRow
import com.nodelike.sikemux.chat.transcript.ActivityStatusLine
import com.nodelike.sikemux.chat.transcript.AgentMarkIcon
import com.nodelike.sikemux.chat.transcript.DoingLine
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.LastNewChatHostStore
import com.nodelike.sikemux.core.NewChatHostCandidate
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.core.resolveDefaultNewChatCore
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.home.hostKindIcon
import com.nodelike.sikemux.stash.StashAdd
import com.nodelike.sikemux.stash.StashAddPrompt
import com.nodelike.sikemux.stash.StashedToast
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val NEW_CHAT_TOAST_MS = 5_000L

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
    val scope = rememberCoroutineScope()
    var hostSheetOpen by remember { mutableStateOf(false) }
    var attachOpen by remember { mutableStateOf(false) }
    var stashOpen by remember { mutableStateOf(false) }
    var stashedPrompt by remember { mutableStateOf<Pair<String?, NewChatKept>?>(null) }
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
    LaunchedEffect(stashedPrompt?.first) {
        if (stashedPrompt?.first != null) {
            delay(NEW_CHAT_TOAST_MS)
            stashedPrompt = null
        }
    }

    val stashPrompt: (NewChatKept) -> Unit = { kept ->
        stashedPrompt = null to kept
        scope.launch {
            runCatching {
                val created = container.stashApi.add(StashAdd.Prompt(StashAddPrompt(text = kept.text)))
                container.stashStore.changed()
                stashedPrompt = created.id to kept
            }.onFailure { error ->
                stashedPrompt = null
                state.putBack(kept)
                state.problem = problemOf(error)
            }
        }
    }

    val parts = rememberNewChatParts(core, snapshot, hostMeta.name, container)

    HostScopedTheme(container, core) {
        Box {
            NewChatScreen(
                live = live,
                hostName = hostMeta.name,
                hostIcon = hostMeta.icon,
                hostOnline = hostMeta.online,
                hostConnecting = hostMeta.connecting,
                state = state,
                parts = parts,
                onSessionCreated = { hostId, sessionId, first ->
                    lastHostStore.set(hostId)
                    if (first.taken.isNotEmpty()) scope.launch { container.stashStore.take(first.taken) }
                    container.router.stashFirstSend(hostId, sessionId, first)
                    container.router.replaceTop(Route.Chat(core = hostId, agentId = sessionId))
                },
                onAttach = { attachOpen = true },
                onStashPrompt = stashPrompt,
                onBack = onBack,
                onPickHost = if (hostOptions.size > 1) ({ hostSheetOpen = true }) else null,
            )

            stashedPrompt?.let { (id, kept) ->
                Box(Modifier.align(Alignment.BottomCenter).padding(bottom = 120.dp)) {
                    StashedToast(
                        stashed = id,
                        onUndo = { undoId ->
                            stashedPrompt = null
                            state.putBack(kept)
                            scope.launch { runCatching { container.stashStore.remove(undoId) } }
                        },
                    )
                }
            }
        }

        NewChatHostSheets(
            container = container,
            state = state,
            hosts = hostOptions,
            selectedCore = core,
            hostSheetOpen = hostSheetOpen,
            attachOpen = attachOpen,
            stashOpen = stashOpen,
            onPickHost = { nextCore ->
                hostSheetOpen = false
                if (nextCore != core) {
                    if (state.written) {
                        carried = state.takeForStash()
                        state.keep()
                    }
                    lastHostStore.set(nextCore)
                    onSwitchCore(nextCore)
                }
            },
            onCloseHost = { hostSheetOpen = false },
            onCloseAttach = { attachOpen = false },
            onOpenStash = {
                attachOpen = false
                stashOpen = true
            },
            onCloseStash = { stashOpen = false },
            onApplyStash = { item -> applyStashItem(scope, container, state, item) },
            onStashPrompt = stashPrompt,
        )
    }
}

@Composable
private fun rememberNewChatParts(
    core: String,
    snapshot: HostSnapshot,
    hostName: String,
    container: AppContainer,
): NewChatParts =
    remember(core, snapshot.catalog, snapshot.view, hostName) {
        NewChatParts(
            mark = { provider, size -> AgentMarkIcon(provider = provider, chief = false, sizeDp = size.value) },
            input = { chatState, placeholder, enabled ->
                NewChatInputField(
                    state = chatState,
                    placeholder = placeholder,
                    enabled = enabled,
                    onFocusChanged = { chatState.focused = it },
                )
            },
            attachments = { chatState ->
                ComposerAttachments(
                    attachments = chatState.attachments,
                    onRemove = chatState::removeAttachment,
                    onRetry = {},
                    chips = chatState.chips,
                    onRemoveChip = chatState::removeChip,
                    core = core,
                    hostFiles = container.hostFiles,
                )
            },
            yolo = { mode, _, locked, onChange ->
                YoloToggle(mode = mode, canSwitch = true, locked = locked, onToggle = onChange)
            },
            modelChip = { provider, model, effort, _, onClick ->
                ModelChip(
                    provider = provider,
                    agentLabel = AgentLooks.label(snapshot.catalog, provider),
                    model = model,
                    effort = effort,
                    onClick = onClick,
                )
            },
            modelSheet = { chatState, launcher, onDismiss ->
                ConfigSheet(
                    provider = launcher.provider,
                    catalog = snapshot.catalog,
                    model = chatState.picked(launcher.model),
                    effort = chatState.picked(launcher.effort),
                    speed = null,
                    onPick = { picker, value -> if (chatState.pick(launcher, picker.id, value)) onDismiss() },
                    onDismissRequest = onDismiss,
                    agents = snapshot.view?.workspace?.launchers.orEmpty().map { it.provider }.distinct(),
                    onAgent = { nextProvider -> chatState.pickAgent(snapshot.view?.workspace, nextProvider) },
                    hostName = hostName,
                    recent = launcher.recentModels.orEmpty(),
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

@Composable
private fun NewChatInputField(
    state: NewChatState,
    placeholder: String,
    enabled: Boolean,
    onFocusChanged: (Boolean) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val style = SikemuxTheme.typography.ui(14.5f).copy(lineHeight = 20.sp, color = palette.ink)
    val field = remember(state) { TextFieldState(state.draft.text, state.draft.selection) }
    val input = remember(state) { InputTransformation { state.syncFromField(asCharSequence().toString(), selection) } }
    val empty by remember(field) { derivedStateOf { field.text.isEmpty() } }
    DisposableEffect(state, field) {
        val sync: (TextFieldValue) -> Unit = { next ->
            if (field.text.toString() != next.text) {
                field.edit {
                    replace(0, length, next.text)
                    selection = TextRange(next.selection.end.coerceIn(0, length))
                }
            }
        }
        sync(state.draft)
        state.onExternalEdit = sync
        onDispose { if (state.onExternalEdit === sync) state.onExternalEdit = null }
    }
    LaunchedEffect(state, field) {
        snapshotFlow { field.selection }.collect { state.syncSelection(it) }
    }
    BasicTextField(
        state = field,
        enabled = enabled,
        inputTransformation = input,
        textStyle = style,
        cursorBrush = SolidColor(palette.accent),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(max = 160.dp)
                .onFocusChanged { onFocusChanged(it.isFocused) },
        decorator = { inner ->
            Box(Modifier.padding(horizontal = 8.dp, vertical = 12.dp)) {
                if (empty) {
                    Text(placeholder, style = style.copy(color = palette.inkFaint), maxLines = 1)
                }
                inner()
            }
        },
    )
}

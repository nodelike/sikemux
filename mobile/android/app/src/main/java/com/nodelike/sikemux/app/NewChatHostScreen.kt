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
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.chat.composer.AgentLooks
import com.nodelike.sikemux.chat.composer.AttachSheet
import com.nodelike.sikemux.chat.composer.Attachment
import com.nodelike.sikemux.chat.composer.AttachmentKind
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
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.URIS
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.stash.StashAdd
import com.nodelike.sikemux.stash.StashItem
import com.nodelike.sikemux.stash.StashKind
import com.nodelike.sikemux.stash.StashPicker
import com.nodelike.sikemux.stash.StashedToast
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.io.File
import java.util.UUID

private const val NEW_CHAT_TOAST_MS = 5_000L

@Composable
internal fun NewChatHostScreen(
    route: Route.NewChat,
    container: AppContainer,
    onBack: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val paired by container.hub.paired.collectAsState()
    val core =
        route.core
            ?: paired.devices.firstOrNull { it.access == DeviceAccess.FULL }?.core
            ?: paired.devices.firstOrNull()?.core
    if (core == null) {
        LaunchedEffect(Unit) { onBack() }
        return
    }

    val live = remember(container.hub, core) { container.hub.live(core) }
    val snapshot by live.state.collectAsState()
    DisposableEffect(container.hub, core) {
        val watch = container.hub.watch(core)
        onDispose { watch.close() }
    }

    val hostName = container.hub.device(core)?.displayName ?: "Host"
    val state = rememberNewChatState(live = live, drafts = container.draftStore, projectId = route.projectId)
    LaunchedEffect(route.launcherId) {
        route.launcherId?.takeIf { it.isNotBlank() }?.let { state.launcherId = it }
    }

    var attachOpen by remember { mutableStateOf(false) }
    var stashOpen by remember { mutableStateOf(false) }
    var stashedPrompt by remember { mutableStateOf<Pair<String?, NewChatKept>?>(null) }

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
                val created = container.stashApi.add(StashAdd(StashKind.PROMPT, text = kept.text.ifBlank { null }))
                container.stashStore.changed()
                stashedPrompt = created.id to kept
            }.onFailure { error ->
                stashedPrompt = null
                state.putBack(kept)
                state.problem = problemOf(error)
            }
        }
    }

    val parts = rememberNewChatParts(core, snapshot, hostName, container)

    Box {
        NewChatScreen(
            live = live,
            hostName = hostName,
            state = state,
            parts = parts,
            onSessionCreated = { hostId, sessionId, first ->
                if (first.taken.isNotEmpty()) scope.launch { container.stashStore.take(first.taken) }
                container.router.stashFirstSend(hostId, sessionId, first)
                container.router.replaceTop(Route.Chat(core = hostId, agentId = sessionId))
            },
            onAttach = { attachOpen = true },
            onStash = { stashOpen = true },
            onStashPrompt = stashPrompt,
            onBack = onBack,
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
        attachOpen = attachOpen,
        stashOpen = stashOpen,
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
            sending = { sending, provider, step ->
                Column(
                    verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                    modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4),
                ) {
                    if (sending.text.isNotBlank()) {
                        Text(sending.text, style = SikemuxTheme.typography.body, color = SikemuxTheme.palette.ink)
                    }
                    ActivityStatusLine(provider, false, DoingLine.of(step ?: "Starting chat"), sending.since)
                }
            },
            welcome = { project ->
                Text(
                    "New chat in $project",
                    style = SikemuxTheme.typography.meta,
                    color = SikemuxTheme.palette.tertiary,
                )
            },
            smartPick = { move, _ -> AccountMoveRow(move) },
        )
    }

@Composable
private fun NewChatHostSheets(
    container: AppContainer,
    state: NewChatState,
    attachOpen: Boolean,
    stashOpen: Boolean,
    onCloseAttach: () -> Unit,
    onOpenStash: () -> Unit,
    onCloseStash: () -> Unit,
    onApplyStash: (StashItem) -> Unit,
    onStashPrompt: (NewChatKept) -> Unit,
) {
    AttachSheet(
        shown = attachOpen,
        room = state.room,
        onDismissRequest = onCloseAttach,
        onAttach = { picked ->
            onCloseAttach()
            state.attach(picked)
        },
        onProblem = { state.problem = it },
        onPickFromStash = onOpenStash,
        onStashPrompt =
            if (state.stashable) {
                {
                    onCloseAttach()
                    onStashPrompt(state.takeForStash())
                }
            } else {
                null
            },
    )
    if (stashOpen) {
        StashPicker(
            store = container.stashStore,
            chosen = emptyList(),
            onToggle = { item ->
                onCloseStash()
                onApplyStash(item)
            },
            onAddNew = { items ->
                onCloseStash()
                items.forEach(onApplyStash)
            },
            onClose = onCloseStash,
            onStashPrompt =
                if (state.stashable) {
                    {
                        onCloseStash()
                        onStashPrompt(state.takeForStash())
                    }
                } else {
                    null
                },
        )
    }
}

private fun applyStashItem(
    scope: CoroutineScope,
    container: AppContainer,
    state: NewChatState,
    item: StashItem,
) {
    if (!item.kind.carriesFile) {
        val label = item.preview?.title ?: item.text?.take(48) ?: item.url ?: "Stashed item"
        state.addChips(listOf(ChatContext(URIS.STASH_URI + item.id, label, item.text.orEmpty())))
        return
    }
    scope.launch {
        runCatching {
            val folder = container.stashStore.downloadFolder(item.id)
            val name = item.name ?: "file"
            val dest = File(folder, name)
            container.stashApi.download(item.id, dest)
            val mime = item.mime ?: "application/octet-stream"
            val kind = if (mime.startsWith("image/")) AttachmentKind.Image else AttachmentKind.File
            val attached =
                Attachment(UUID.randomUUID().toString(), kind, name, mime, dest.absolutePath, dest.length())
            state.attach(listOf(attached))
        }.onFailure { state.problem = problemOf(it) }
    }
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

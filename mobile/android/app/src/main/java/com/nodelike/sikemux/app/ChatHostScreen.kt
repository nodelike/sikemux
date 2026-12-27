package com.nodelike.sikemux.app

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.asks.chatOpenCalls
import com.nodelike.sikemux.asks.nextChatSnoozeExpiryMs
import com.nodelike.sikemux.chat.composer.ComposerChat
import com.nodelike.sikemux.chat.composer.ComposerChatState
import com.nodelike.sikemux.chat.composer.ComposerDraft
import com.nodelike.sikemux.chat.composer.ComposerFocus
import com.nodelike.sikemux.chat.composer.ComposerSession
import com.nodelike.sikemux.chat.composer.ConnectionLink
import com.nodelike.sikemux.chat.composer.MentionSearch
import com.nodelike.sikemux.chat.composer.Outbox
import com.nodelike.sikemux.chat.composer.OutboxChat
import com.nodelike.sikemux.chat.composer.Upload
import com.nodelike.sikemux.chat.transcript.ChatAttached
import com.nodelike.sikemux.chat.transcript.ChatOutboxOverlay
import com.nodelike.sikemux.chat.transcript.ChatScreen
import com.nodelike.sikemux.chat.transcript.ChatScreenNavigation
import com.nodelike.sikemux.chat.transcript.ChatSession
import com.nodelike.sikemux.chat.transcript.DiskKeptChat
import com.nodelike.sikemux.chat.transcript.NoOpKeptChat
import com.nodelike.sikemux.chat.transcript.UnsentStatus
import com.nodelike.sikemux.chat.transcript.hasRecentPrompts
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostLive
import com.nodelike.sikemux.home.AwayToastController
import com.nodelike.sikemux.voice.joinDictated
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay

private const val STASH_TOAST_MS = 5_000L

@Composable
internal fun ChatHostScreen(
    route: Route.Chat,
    container: AppContainer,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val core = route.core
    val agentId = route.agentId
    val showcase by container.showcaseMode.collectAsState()
    val live = remember(container.hub, core) { container.hub.live(core) }
    val hostSnap by live.state.collectAsState()
    val phoneOffline by container.hub.phoneOffline.collectAsState()
    val stash by container.stashStore.stash.collectAsState()
    val chatDetail by container.chatDetailStore.detail.collectAsState()
    val dictationDraftTick by container.router.dictationDraftTick.collectAsState()
    val focus = remember(core, agentId) { ComposerFocus() }

    val keptStore =
        remember(core, agentId, showcase) {
            if (showcase) NoOpKeptChat else DiskKeptChat(container.keptView, core, agentId)
        }
    val chatSession =
        remember(core, agentId, keptStore) {
            ChatSession(core, agentId, container.hub, keptStore, container.hostFiles, scope)
        }
    DisposableEffect(chatSession) { onDispose { chatSession.close() } }
    val chatState by chatSession.state.collectAsState()

    val draft =
        remember(core, agentId, chatSession) {
            ComposerDraft(core, agentId, scope, container.draftStore, { chatSession.state.value.rows.head.draft }) {
                live.connection
            }
        }
    DisposableEffect(draft) { onDispose { draft.keep() } }
    val outbox = rememberChatOutbox(core, agentId, scope, container, live, chatSession)
    val composerChatState =
        rememberUpdatedState<ComposerChatState?>(
            ComposerChatState(
                head = chatState.rows.head,
                attached = chatState.attached == ChatAttached.Live,
                busy = chatState.rows.running,
            ),
        )
    val composerSession =
        rememberComposerSession(core, agentId, scope, draft, outbox, live, composerChatState, container)
    val mentions =
        remember(core, agentId, draft) {
            MentionSearch(agentId, draft, scope, { live.connection }, { live.currentSnapshot.view })
        }

    var stashPickerOpen by remember { mutableStateOf(false) }
    var stashedPromptId by remember { mutableStateOf<String?>(null) }
    var awaySheetOpen by remember { mutableStateOf(false) }
    var wasRunning by remember { mutableStateOf(false) }
    var scrollToLatestTick by remember { mutableIntStateOf(0) }
    var openRecentTick by remember { mutableIntStateOf(0) }
    val awayToast = remember(scope) { AwayToastController(scope) }

    LaunchedEffect(core, agentId) { container.notifyHooks.dismissFor(core, agentId) }
    LaunchedEffect(chatSession, chatState.attached, hostSnap.isOpen, outbox, composerSession, draft) {
        if (chatState.attached == ChatAttached.Live && hostSnap.isOpen) {
            outbox.pushWaiting()
            composerSession.uploadPending()
            draft.saveNow()
            val pending = container.router.consumeFirstSend(core, agentId)
            if (pending != null) {
                if (pending.text.isNotBlank() || pending.sent.isNotEmpty()) {
                    outbox.deliver(text = pending.text, files = pending.sent)
                } else {
                    focus.request()
                }
            }
        }
    }
    LaunchedEffect(chatSession, chatState.rows, composerSession, outbox, draft) {
        val running = chatState.rows.running
        composerSession.syncRunning(running)
        outbox.settle(turnEnded = wasRunning && !running)
        wasRunning = running
        outbox.dropTaken()
        draft.takeIn()
    }
    val appLock by container.lockStore.state.collectAsState()
    ConsumePendingDictationDraftEffect(
        unlocked = appLock.isOpen,
        core = core,
        agentId = agentId,
        attached = chatState.attached,
        isOpen = hostSnap.isOpen,
        tick = dictationDraftTick,
        router = container.router,
        draft = draft,
        focus = focus,
    )
    LaunchedEffect(stashedPromptId) {
        if (stashedPromptId != null) {
            delay(STASH_TOAST_MS)
            stashedPromptId = null
        }
    }

    val view = hostSnap.view
    val info = remember(view, agentId) { view?.chats?.firstOrNull { it.agentId == agentId } }
    val shownAgent = remember(view, agentId) { view?.inbox?.agents?.firstOrNull { it.agentId == agentId } }
    LaunchedEffect(core, shownAgent?.project) {
        shownAgent?.project?.let { container.dictation.targetPrefs.noteOpenProject(core, it) }
    }
    var snoozeTick by remember(core, agentId) { mutableIntStateOf(0) }
    val nextSnoozeExpiryMs =
        remember(view, agentId, snoozeTick) { nextChatSnoozeExpiryMs(view, agentId) }
    LaunchedEffect(nextSnoozeExpiryMs) {
        val expiry = nextSnoozeExpiryMs ?: return@LaunchedEffect
        val waitMs = (expiry - System.currentTimeMillis()).coerceAtLeast(0L) + 1L
        delay(waitMs)
        snoozeTick += 1
    }
    val openCalls =
        remember(view, agentId, snoozeTick) { chatOpenCalls(view, agentId) }
    val askerFaceOf: (String) -> AgentFace? =
        remember(view) {
            val workspaceFaces = view?.workspace?.agents.orEmpty().associate { it.id to it.face }
            val inboxFaces = view?.inbox?.agents.orEmpty().associate { it.agentId to it.face }
            val lookup: (String) -> AgentFace? = { id -> workspaceFaces[id] ?: inboxFaces[id] }
            lookup
        }
    val device = container.hub.device(core)
    val provider = info?.provider ?: shownAgent?.cli ?: "agent"
    val composerChat =
        remember(
            provider,
            view,
            hostSnap.catalog,
            hostSnap.isOpen,
            phoneOffline,
            device,
            chatState.rows.head.capabilities,
        ) {
            val launcher = view?.workspace?.launchers?.firstOrNull { it.provider == provider }
            val placeholder = offlineComposerPlaceholder(hostSnap.isOpen, phoneOffline)
            ComposerChat(
                provider = provider,
                catalog = hostSnap.catalog,
                hostName = device?.displayName ?: "the host",
                placeholder = placeholder,
                steers = chatState.rows.head.capabilities.steering == true,
                watchOnly = device?.access == DeviceAccess.WATCH,
                offline = !hostSnap.isOpen,
                agents = view?.workspace?.launchers.orEmpty().map { it.provider }.distinct(),
                recent = launcher?.recentModels.orEmpty(),
            )
        }
    val outboxOverlay = rememberOutboxOverlay(outbox)
    val navigation =
        remember(core, agentId, container, onBack, shownAgent != null, draft) {
            ChatScreenNavigation(
                onBack = onBack,
                onOpenAgent = { nextId -> container.router.push(Route.Chat(core, nextId)) },
                onOpenArtifact = { pageId, title -> container.router.push(Route.Artifact(core, pageId, title)) },
                onOpenUrl = { url -> openExternalUrl(context, url) },
                onOpenAway = if (shownAgent != null) ({ awaySheetOpen = true }) else null,
                onPickRecentPrompt = { picked -> draft.write(picked) },
                onSaveImage = { img, name -> saveImageToGallery(context, img, name) },
                onShareImage = { img, name -> shareImageBitmap(context, img, name) },
            )
        }

    val initialFindQuery =
        remember(route.pendingFind) {
            route.pendingFind?.runs?.filter { it.found == true }?.joinToString("") { it.text }?.ifBlank { null }
        }
    val hasRecent = remember(chatState.rows.messages) { chatSession.hasRecentPrompts() }
    ChatScreen(
        hub = container.hub,
        session = chatSession,
        fileCache = container.hostFiles,
        navigation = navigation,
        outbox = outboxOverlay,
        initialFindQuery = initialFindQuery,
        scrollToLatestTick = scrollToLatestTick,
        openRecentTick = openRecentTick,
        detail = chatDetail,
        composerSlot = { _, _, liveStrip ->
            ChatComposerArea(
                core = core,
                container = container,
                draft = draft,
                composerSession = composerSession,
                mentions = mentions,
                composerChat = composerChat,
                focus = focus,
                stash = stash,
                openCalls = openCalls,
                askerFaceOf = askerFaceOf,
                liveStrip = liveStrip,
                stashedPromptId = stashedPromptId,
                onClearStashed = { stashedPromptId = null },
                onOpenStashPicker = { stashPickerOpen = true },
                onStashed = { stashedPromptId = it },
                onSent = { scrollToLatestTick += 1 },
                onRecent = if (hasRecent) ({ openRecentTick += 1 }) else null,
            )
        },
    )

    ChatHostOverlays(
        core = core,
        container = container,
        draft = draft,
        composerSession = composerSession,
        shownAgent = shownAgent,
        stashPickerOpen = stashPickerOpen,
        awaySheetOpen = awaySheetOpen,
        awayToast = awayToast,
        onDismissStash = { stashPickerOpen = false },
        onStashed = { stashedPromptId = it },
        onDismissAway = { awaySheetOpen = false },
    )
}

@Composable
private fun rememberChatOutbox(
    core: String,
    agentId: String,
    scope: CoroutineScope,
    container: AppContainer,
    live: HostLive,
    chatSession: ChatSession,
): Outbox =
    remember(core, agentId, chatSession) {
        Outbox(
            core = core,
            agentId = agentId,
            scope = scope,
            store = container.outboxStore,
            link = { live.connection?.let { ConnectionLink(it, agentId) } },
            chat = {
                val rows = chatSession.state.value.rows
                OutboxChat(rows.messages.mapNotNull { it.promptId }.toSet(), rows.head.queued, rows.running)
            },
            attached = { chatSession.state.value.attached == ChatAttached.Live },
        )
    }

@Composable
private fun rememberComposerSession(
    core: String,
    agentId: String,
    scope: CoroutineScope,
    draft: ComposerDraft,
    outbox: Outbox,
    live: HostLive,
    chatState: State<ComposerChatState?>,
    container: AppContainer,
): ComposerSession =
    remember(core, agentId, draft, outbox, chatState) {
        ComposerSession(
            core = core,
            agentId = agentId,
            scope = scope,
            draft = draft,
            outbox = outbox,
            connection = { live.connection },
            state = chatState,
            onSideChat = { sideId -> container.router.push(Route.Chat(core, sideId)) },
        )
    }

@Composable
private fun rememberOutboxOverlay(outbox: Outbox): ChatOutboxOverlay =
    remember(outbox.rows, outbox.unsent, outbox.sending) {
        ChatOutboxOverlay(
            rows = outbox.rows,
            unsent =
                outbox.unsent.mapValues { (_, u) ->
                    UnsentStatus(u.state == Upload.Sending, u.state == Upload.Failed, u.problem)
                },
            onRetryUnsent = outbox::retry,
            sending = outbox.sending,
        )
    }

@Composable
private fun ConsumePendingDictationDraftEffect(
    unlocked: Boolean,
    core: String,
    agentId: String,
    attached: ChatAttached,
    isOpen: Boolean,
    tick: Long,
    router: Router,
    draft: ComposerDraft,
    focus: ComposerFocus,
) {
    LaunchedEffect(core, agentId, attached, isOpen, tick, draft, unlocked) {
        if (!unlocked) return@LaunchedEffect
        if (attached != ChatAttached.Live && isOpen) return@LaunchedEffect
        val pending = router.consumeDictationDraft(core, agentId) ?: return@LaunchedEffect
        draft.takeIn()
        val merged = joinDictated(draft.text, pending.text)
        if (merged != draft.text) draft.write(merged)
        draft.saveNow()
        focus.request()
    }
}

private fun offlineComposerPlaceholder(
    isOpen: Boolean,
    phoneOffline: Boolean,
): String =
    when {
        isOpen -> "Message"
        phoneOffline -> "Phone offline — message sends when back online"
        else -> "Host offline — message sends when back online"
    }

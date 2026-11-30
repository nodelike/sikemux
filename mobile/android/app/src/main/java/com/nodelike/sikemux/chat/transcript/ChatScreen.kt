package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.HostPhase
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Immutable
data class ChatOutboxOverlay(
    val rows: List<com.nodelike.sikemux.core.ChatMessage> = emptyList(),
    val unsent: Map<String, UnsentStatus> = emptyMap(),
    val onRetryUnsent: (String) -> Unit = {},
    val sending: Boolean = false,
)

@Immutable
data class ChatScreenNavigation(
    val onBack: () -> Unit = {},
    val onOpenAgent: (String) -> Unit = {},
    val onOpenArtifact: (String, String) -> Unit = { _, _ -> },
    val onOpenUrl: (String) -> Unit = {},
    val onOpenAway: (() -> Unit)? = null,
    val onPickRecentPrompt: ((String) -> Unit)? = null,
    val onSaveImage: ((ImageBitmap, String) -> Unit)? = null,
    val onShareImage: ((ImageBitmap, String) -> Unit)? = null,
)

@Immutable
internal data class ChatScreenHeaderInfo(
    val hostName: String,
    val watchOnly: Boolean,
    val provider: String,
    val isChief: Boolean,
    val heading: String?,
    val handle: String?,
    val listedPresent: Boolean,
    val crew: TranscriptCrew,
    val crumbs: List<NamedAgentInfo>,
)

@Composable
fun ChatScreen(
    hub: Hub,
    session: ChatSession,
    fileCache: HostFiles?,
    navigation: ChatScreenNavigation = ChatScreenNavigation(),
    outbox: ChatOutboxOverlay = ChatOutboxOverlay(),
    permissionDockSlot: @Composable (ChatSessionState) -> Unit = {},
    composerSlot: @Composable (ChatSessionState, Boolean) -> Unit = { _, _ -> },
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val scope = rememberCoroutineScope()
    val live = remember(hub, session.core) { hub.live(session.core) }
    val hostSnap by live.state.collectAsState()
    val state by session.state.collectAsState()
    val view = hostSnap.view
    val info = remember(view, session.agentId) { view?.chats?.firstOrNull { it.agentId == session.agentId } }
    val header = rememberHeaderInfo(hub, session, view, state, info)

    var menuOpen by remember { mutableStateOf(false) }
    var liveSheetOpen by remember { mutableStateOf(false) }
    var recentSheetOpen by remember { mutableStateOf(false) }
    var findOpen by remember { mutableStateOf(false) }
    var revealRowId by remember { mutableStateOf<String?>(null) }

    val findController = rememberChatFindController(session, scope) { revealRowId = it }
    val findState by findController.state.collectAsState()

    ChatSessionEffects(hub, session, live, hostSnap.isOpen, info, state.rows.running)

    val liveWork = remember(state.rows) { LiveWork.from(state.rows) }
    val showOffline = !hostSnap.isOpen && !hostSnap.quietReconnect
    val isClosed = hostSnap.phase is HostPhase.Offline
    val closedProblem = (hostSnap.phase as? HostPhase.Offline)?.problem.orEmpty()
    val canEdit = canEditMessages(state, header.watchOnly)
    val entries = rememberShownEntries(state, outbox, canEdit)
    val rowContext =
        buildRowContext(session, header, state, if (findOpen) findState.finding else null, fileCache)
    val rowCallbacks = rememberRowCallbacks(session, navigation, outbox.onRetryUnsent) { revealRowId = it }

    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding()
                .navigationBarsPadding()
                .imePadding(),
    ) {
        ChatHeaderBar(
            provider = header.provider,
            chief = header.isChief,
            heading = header.heading,
            handle = header.handle,
            crumbs = header.crumbs,
            onBack = navigation.onBack,
            onOpenAgent = navigation.onOpenAgent,
            onOpenMenu = { menuOpen = true },
        )
        Hairline(color = palette.border.copy(alpha = 0.7f))

        Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
            ChatScreenBody(
                state = state,
                entries = entries,
                header = header,
                isClosed = isClosed,
                isConnecting = hostSnap.isConnecting,
                isHostOpen = hostSnap.isOpen,
                closedProblem = closedProblem,
                revealRowId = revealRowId,
                onRevealed = { revealRowId = null },
                onRetryHost = { hub.retry(session.core) },
                session = session,
                rowContext = rowContext,
                rowCallbacks = rowCallbacks,
            )
        }

        if (state.attached == ChatAttached.Live) {
            ChatBottomDock(
                state = state,
                showOffline = showOffline,
                isClosed = isClosed,
                closedProblem = closedProblem,
                hostName = header.hostName,
                provider = header.provider,
                liveWork = liveWork,
                findOpen = findOpen,
                findState = findState,
                findController = findController,
                onRetryHost = { hub.retry(session.core) },
                onDismissNotice = session::dismissNotice,
                onCloseFind = {
                    findController.close()
                    findOpen = false
                },
                onOpenLiveSheet = { liveSheetOpen = true },
                permissionDockSlot = permissionDockSlot,
                composerSlot = composerSlot,
            )
        }
    }

    ChatScreenSheets(
        session = session,
        state = state,
        header = header,
        liveWork = liveWork,
        navigation = navigation,
        menuOpen = menuOpen,
        liveSheetOpen = liveSheetOpen,
        recentSheetOpen = recentSheetOpen,
        onDismissMenu = { menuOpen = false },
        onOpenFind = { findOpen = true },
        onOpenRecent = { recentSheetOpen = true },
        onDismissLive = { liveSheetOpen = false },
        onDismissRecent = { recentSheetOpen = false },
    )
}

@Composable
private fun rememberHeaderInfo(
    hub: Hub,
    session: ChatSession,
    view: com.nodelike.sikemux.core.DeviceView?,
    state: ChatSessionState,
    info: com.nodelike.sikemux.core.ChatInfo?,
): ChatScreenHeaderInfo {
    val device = hub.device(session.core)
    val hostName = device?.displayName ?: "the host"
    val watchOnly = device?.access == DeviceAccess.WATCH
    val listed = remember(view, session.agentId) { view?.inbox?.agents?.firstOrNull { it.agentId == session.agentId } }
    val provider = info?.provider ?: "agent"
    val isChief = state.rows.head.chief == true || listed?.chief == true
    val crew = remember(view, session.agentId) { TranscriptCrew.fromView(view).writtenBy(session.agentId) }
    val crumbs =
        remember(view, session.agentId, listed?.project) {
            TranscriptCrew.crumbs(session.agentId, listed?.project, view)
        }
    val ownTitle = state.rows.head.title ?: if (listed?.titled == true) listed.title else null
    val fallbackHeading = if (info?.name == null) listed?.title ?: provider else null
    val heading = if (isChief) "Chief of Staff" else ownTitle ?: fallbackHeading
    val handle = info?.name?.let(ChatWords::formatHandle) ?: if (isChief) "@Chief" else null
    return ChatScreenHeaderInfo(
        hostName = hostName,
        watchOnly = watchOnly,
        provider = provider,
        isChief = isChief,
        heading = heading,
        handle = handle,
        listedPresent = listed != null,
        crew = crew,
        crumbs = crumbs,
    )
}

@Composable
private fun ChatSessionEffects(
    hub: Hub,
    session: ChatSession,
    live: com.nodelike.sikemux.core.HostLive,
    isHostOpen: Boolean,
    info: com.nodelike.sikemux.core.ChatInfo?,
    running: Boolean,
) {
    DisposableEffect(hub, session.core, session.agentId) {
        val watch = hub.watch(session.core)
        onDispose {
            watch.close()
            session.keep()
        }
    }
    DisposableEffect(live, isHostOpen) {
        val hold = session.hold(live.connection)
        onDispose { hold.close() }
    }
    LaunchedEffect(info) { session.hostSaw(info) }
    var wasRunning by remember { mutableStateOf(running) }
    LaunchedEffect(running) {
        if (wasRunning && !running) Haptics.streamDone()
        wasRunning = running
    }
}

@Composable
private fun rememberChatFindController(
    session: ChatSession,
    scope: kotlinx.coroutines.CoroutineScope,
    onRevealRow: (String) -> Unit,
): ChatFindController =
    remember(session) {
        ChatFindController(
            scope = scope,
            searchRemote = session::find,
            reachRow = session::reach,
            onShowHit = { hit ->
                val row = session.state.value.rows.messages.firstOrNull { it.id == hit.row }
                row?.fold?.let { fold ->
                    if (!session.state.value.isFoldOpen(FoldKeys.work(fold.id), false)) {
                        val kept = fold.shown.map { it.toInt() }.toHashSet()
                        val tucked = row.parts.withIndex().none { (idx, p) -> idx in kept && p.partId == hit.part }
                        if (tucked) session.setFold(FoldKeys.work(fold.id), true)
                    }
                }
                row?.team?.let { team -> session.setFold(FoldKeys.teamAll(team.id), true) }
                onRevealRow(hit.row)
            },
        )
    }

private fun canEditMessages(
    state: ChatSessionState,
    watchOnly: Boolean,
): Boolean =
    !watchOnly &&
        state.rows.head.capabilities.editing == true &&
        state.rows.head.connection == ChatConnection.READY &&
        !state.rows.running &&
        state.attached == ChatAttached.Live

@Composable
private fun rememberShownEntries(
    state: ChatSessionState,
    outbox: ChatOutboxOverlay,
    canEdit: Boolean,
): List<ShownRowEntry> =
    remember(
        state.rows,
        outbox.rows,
        outbox.unsent,
        outbox.sending,
        state.folds,
        state.openStripRowId,
        state.editingRowId,
        canEdit,
    ) {
        val mergedRows =
            if (outbox.rows.isEmpty() && !outbox.sending) {
                state.rows
            } else {
                state.rows.copy(
                    head = state.rows.head.copy(running = state.rows.running || outbox.sending),
                    messages = state.rows.messages + outbox.rows,
                )
            }
        val msgs = mergedRows.messages
        ShownRows.buildEntries(
            rows = mergedRows,
            isOpen = state::isFoldOpen,
            decorate = { message, look ->
                val unsent = outbox.unsent[message.id]
                val strip = if (message.id == state.openStripRowId) StripHelper.of(msgs, message.id) else null
                val editable =
                    canEdit && unsent == null && message.role == ChatRole.USER && message.promptId != null &&
                        message.context.isNullOrEmpty()
                look.copy(
                    strip = strip,
                    editable = editable,
                    editing = editable && message.id == state.editingRowId,
                    unsent = unsent,
                )
            },
        )
    }

@Composable
private fun buildRowContext(
    session: ChatSession,
    header: ChatScreenHeaderInfo,
    state: ChatSessionState,
    finding: Finding?,
    fileCache: HostFiles?,
): TranscriptRowContext {
    val subagentLookup: (String) -> SubagentCard? =
        remember(state.rows) { { sessionId -> findSubagentCard(state.rows, sessionId) } }
    return TranscriptRowContext(
        core = session.core,
        agentId = session.agentId,
        provider = header.provider,
        chief = header.isChief,
        crew = header.crew,
        finding = finding,
        subagentRows = state.rows.subagentRows,
        subagentLookup = subagentLookup,
        leftOutRestored = state.leftOut,
        watchedParts = state.watchedParts,
        isFoldOpen = state::isFoldOpen,
        setFold = session::setFold,
        markWatched = session::markWatched,
        loadToolDetail = session::toolDetail,
        fileCache = fileCache,
    )
}

@Composable
private fun rememberRowCallbacks(
    session: ChatSession,
    navigation: ChatScreenNavigation,
    onRetryUnsent: (String) -> Unit,
    onRevealRow: (String) -> Unit,
): MessageRowCallbacks =
    remember(session, navigation, onRetryUnsent) {
        MessageRowCallbacks(
            onTapMessage = { session.toggleStrip(it.id) },
            onRetryUnsent = onRetryUnsent,
            onStartEdit = {
                session.startEdit(it.id)
                onRevealRow(it.id)
            },
            onCancelEdit = session::cancelEdit,
            onSendEdit = session::editMessage,
            onToggleWork = { session.toggleFold(FoldKeys.work(it), false) },
            onToggleTeam = {
                val key = FoldKeys.team(it)
                session.setFold(key, !session.state.value.isFoldOpen(key, false))
                session.setFold(FoldKeys.teamAll(it), false)
            },
            onShowTeamAll = { session.setFold(FoldKeys.teamAll(it), true) },
            onToggleLeftOut = session::toggleLeftOut,
            onOpenUrl = navigation.onOpenUrl,
            onOpenAgent = navigation.onOpenAgent,
            onOpenSubagent = navigation.onOpenAgent,
            onOpenArtifact = navigation.onOpenArtifact,
            onOpenImage = session::openPicture,
            onOpenHostImage = session::openHostPicture,
        )
    }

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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import com.nodelike.sikemux.browser.BrowserTakeoverSheet
import com.nodelike.sikemux.browser.rememberBrowserTabs
import com.nodelike.sikemux.chat.dock.DockMoment
import com.nodelike.sikemux.chat.dock.WorkTray
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.HostPhase
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.launch

@Composable
fun ChatScreen(
    hub: Hub,
    session: ChatSession,
    fileCache: HostFiles?,
    navigation: ChatScreenNavigation = ChatScreenNavigation(),
    outbox: ChatOutboxOverlay = ChatOutboxOverlay(),
    permissionDockSlot: @Composable (ChatSessionState) -> Unit = {},
    composerSlot: @Composable (ChatSessionState, Boolean, (@Composable (DockMoment) -> Unit)?) -> Unit = { _, _, _ -> },
    initialFindQuery: String? = null,
    scrollToLatestTick: Int = 0,
    openRecentTick: Int = 0,
    modifier: Modifier = Modifier,
    detail: ChatDetail = ChatDetail.QUIET,
) {
    val palette = SikemuxTheme.palette
    val scope = rememberCoroutineScope()
    val live = remember(hub, session.core) { hub.live(session.core) }
    val hostSnap by live.state.collectAsState()
    val phoneOffline by hub.phoneOffline.collectAsState()
    val state by session.state.collectAsState()
    val view = hostSnap.view
    val info = remember(view, session.agentId) { view?.chats?.firstOrNull { it.agentId == session.agentId } }
    val header = rememberHeaderInfo(hub, session, hostSnap, state, info)

    var menuOpen by remember { mutableStateOf(false) }
    var recentSheetOpen by remember { mutableStateOf(false) }
    var findOpen by remember { mutableStateOf(false) }
    var revealRowId by remember { mutableStateOf<String?>(null) }
    var liveOpen by remember(session) { mutableStateOf(false) }
    var openSubagent by remember(session) { mutableStateOf<String?>(null) }
    val normalizedDetail = detail.normalized()
    var lastDetail by remember(session) { mutableStateOf(normalizedDetail) }
    LaunchedEffect(session, normalizedDetail) {
        if (lastDetail != normalizedDetail) {
            lastDetail = normalizedDetail
            liveOpen = false
            session.clearFoldOverrides()
        }
    }
    LaunchedEffect(state.rows.running) {
        if (!state.rows.running) liveOpen = false
    }

    val findController = rememberChatFindController(session, scope) { revealRowId = it }
    val findState by findController.state.collectAsState()
    LaunchedEffect(initialFindQuery, state.attached) {
        val q = initialFindQuery?.takeIf { it.isNotBlank() } ?: return@LaunchedEffect
        if (state.attached == ChatAttached.Live && !findOpen) {
            findOpen = true
            findController.setQuery(q)
        }
    }
    LaunchedEffect(openRecentTick) { if (openRecentTick > 0) recentSheetOpen = true }

    ChatSessionEffects(hub, session, live, hostSnap.isOpen, info, state.rows.running)

    val browserTabs = rememberBrowserTabs(hub, session.core, session.agentId, following = !header.watchOnly)
    val browserState by browserTabs.state.collectAsState()
    var browserOpen by remember { mutableStateOf(false) }
    val work = rememberDockWork(session.agentId, view, state.rows)
    val showOffline = !hostSnap.isOpen && (phoneOffline || !hostSnap.quietReconnect)
    val isClosed = hostSnap.phase is HostPhase.Offline
    val closedProblem = (hostSnap.phase as? HostPhase.Offline)?.problem.orEmpty()
    val canEdit = canEditMessages(state, header.watchOnly)
    val entries = rememberShownEntries(state, outbox, canEdit, normalizedDetail, liveOpen)
    val rowContext =
        buildRowContext(session, header, state, if (findOpen) findState.finding else null, fileCache, normalizedDetail)
    val rowCallbacks =
        rememberRowCallbacks(
            session = session,
            navigation = navigation,
            onRetryUnsent = outbox.onRetryUnsent,
            detail = normalizedDetail,
            onRevealRow = { revealRowId = it },
            onToggleLive = { liveOpen = !liveOpen },
            onOpenSubagent = { openSubagent = it },
        )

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
            face = header.face,
            turn = header.turn,
            faceMotion = header.faceMotion,
            browserTabCount = browserState.tabs.size.takeUnless { header.watchOnly },
            onOpenBrowser = { browserOpen = true },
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
                scrollToLatestTick = scrollToLatestTick,
                phoneOffline = phoneOffline,
            )
        }

        if (state.attached == ChatAttached.Live) {
            ChatBottomDock(
                state = state,
                showOffline = showOffline,
                isClosed = isClosed,
                closedProblem = closedProblem,
                hostName = header.hostName,
                workTray =
                    if (work.any) {
                        { moment ->
                            WorkTray(
                                work = work,
                                acts =
                                    dockActs(
                                        hub,
                                        session,
                                        state,
                                        header,
                                        hostSnap.catalog,
                                        navigation,
                                    ) { openSubagent = it },
                                moment = moment,
                            )
                        }
                    } else {
                        null
                    },
                findOpen = findOpen,
                findState = findState,
                findController = findController,
                onRetryHost = { hub.retry(session.core) },
                onDismissNotice = session::dismissNotice,
                onCloseFind = {
                    findController.close()
                    findOpen = false
                },
                permissionDockSlot = permissionDockSlot,
                composerSlot = composerSlot,
                phoneOffline = phoneOffline,
            )
        }
    }

    ChatScreenSheets(
        session = session,
        state = state,
        header = header,
        navigation = navigation,
        menuOpen = menuOpen,
        recentSheetOpen = recentSheetOpen,
        onDismissMenu = { menuOpen = false },
        onOpenFind = { findOpen = true },
        onOpenRecent = { recentSheetOpen = true },
        onDismissRecent = { recentSheetOpen = false },
    )
    openSubagent?.let { id ->
        SubagentChat(id, state.rows, rowContext, rowCallbacks, onClose = { openSubagent = null })
    }
    if (browserOpen) {
        BrowserTakeoverSheet(hub = hub, core = session.core, agentId = session.agentId, onClose = {
            browserOpen = false
            scope.launch { browserTabs.refresh() }
        })
    }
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
    DisposableEffect(hub, session) {
        val watch = hub.watch(session.core)
        onDispose {
            watch.close()
            session.keep()
        }
    }
    DisposableEffect(session, live, isHostOpen, live.connection) {
        val hold = session.hold(live.connection)
        onDispose { hold.close() }
    }
    LaunchedEffect(session, info) { session.hostSaw(info) }
    val active = LocalAnimationsActive.current
    var wasRunning by remember(session) { mutableStateOf(running) }
    LaunchedEffect(session, running) {
        if (wasRunning && !running && active) Haptics.streamDone()
        wasRunning = running
    }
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

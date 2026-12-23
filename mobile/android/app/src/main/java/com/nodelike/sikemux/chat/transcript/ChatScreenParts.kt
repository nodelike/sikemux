package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.ChatInfo
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FaceStyle
import com.nodelike.sikemux.core.FindHit
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.design.BuddyArt
import kotlinx.coroutines.CoroutineScope

@Immutable
data class ChatOutboxOverlay(
    val rows: List<ChatMessage> = emptyList(),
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
    val face: AgentFace? = null,
    val faceMotion: Boolean = false,
    val turn: TurnState? = null,
)

@Composable
internal fun rememberHeaderInfo(
    hub: Hub,
    session: ChatSession,
    view: DeviceView?,
    state: ChatSessionState,
    info: ChatInfo?,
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
    val saved = remember(view, session.agentId) { view?.workspace?.agents?.firstOrNull { it.id == session.agentId } }
    val face =
        remember(listed?.face, saved, view?.faceStyle, session.agentId) {
            resolveHeaderFace(listed?.face, saved != null, saved?.face, view?.faceStyle, session.agentId)
        }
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
        face = face,
        faceMotion = view?.faceStyle?.motion ?: false,
        turn = state.rows.head.turn ?: listed?.turn,
    )
}

private fun resolveHeaderFace(
    listedFace: AgentFace?,
    hasSaved: Boolean,
    savedFace: AgentFace?,
    faceStyle: FaceStyle?,
    agentId: String,
): AgentFace? =
    when {
        listedFace != null -> listedFace
        hasSaved -> savedFace
        faceStyle?.on == true ->
            BuddyArt.styledFace(agentId, faceStyle.pack, faceStyle.shape)?.let {
                AgentFace(it.pack, it.shape, it.color.toLong(), it.box)
            }
        else -> null
    }

@Composable
internal fun ChatScreenBody(
    state: ChatSessionState,
    entries: List<ShownRowEntry>,
    header: ChatScreenHeaderInfo,
    isClosed: Boolean,
    isConnecting: Boolean,
    isHostOpen: Boolean,
    closedProblem: String,
    revealRowId: String?,
    onRevealed: () -> Unit,
    onRetryHost: () -> Unit,
    session: ChatSession,
    rowContext: TranscriptRowContext,
    rowCallbacks: MessageRowCallbacks,
    scrollToLatestTick: Int = 0,
    liveOpen: Boolean = false,
    onToggleLiveOpen: (() -> Unit)? = null,
) {
    val placed = state.rows.head.placed
    Box(modifier = Modifier.fillMaxSize()) {
        when {
            state.attached != ChatAttached.Live && state.rows.messages.isEmpty() ->
                ChatEmptyStatus(
                    attached = state.attached,
                    restoringCache = state.restoringCache,
                    isClosed = isClosed,
                    isConnecting = isConnecting,
                    closedProblem = closedProblem,
                    problem = state.problem,
                    hostName = header.hostName,
                    onRetryHost = onRetryHost,
                    onRetryChat = session::retry,
                    modifier = Modifier.align(Alignment.Center),
                )
            state.rows.messages.isEmpty() && placed != null ->
                SmartPickBanner(
                    move = placed,
                    provider = header.provider,
                    modifier = Modifier.align(Alignment.TopCenter),
                )
            else ->
                TranscriptList(
                    entries = entries,
                    running = state.rows.running,
                    hasEarlier = state.hasEarlier,
                    earlier = state.earlier,
                    earlierLost = state.rows.head.earlierLost,
                    revealRowId = revealRowId,
                    onRevealed = onRevealed,
                    onLoadEarlier = session::loadEarlier,
                    ctx = rowContext,
                    callbacks = rowCallbacks,
                    scrollToLatestTick = scrollToLatestTick,
                    footer = {
                        TranscriptFooterBody(
                            state = state,
                            provider = header.provider,
                            chief = header.isChief,
                            hostName = header.hostName,
                            canAct = !header.watchOnly && state.attached == ChatAttached.Live && isHostOpen,
                            loadAccounts = session::loadAccounts,
                            onRetryAttach = session::retry,
                            onFailedTurn = session::failedTurn,
                            onMoveAccount = session::moveToAccount,
                            onHandOff = session::handOff,
                            crew = header.crew,
                            onOpenAgent = rowCallbacks.onOpenAgent,
                            face = header.face,
                            faceMotion = header.faceMotion,
                            detail = rowContext.detail,
                            liveOpen = liveOpen,
                            onToggleLiveOpen = onToggleLiveOpen,
                        )
                    },
                )
        }
    }
}

@Composable
internal fun ChatScreenSheets(
    session: ChatSession,
    state: ChatSessionState,
    header: ChatScreenHeaderInfo,
    liveWork: LiveWork,
    navigation: ChatScreenNavigation,
    menuOpen: Boolean,
    liveSheetOpen: Boolean,
    recentSheetOpen: Boolean,
    onDismissMenu: () -> Unit,
    onOpenFind: () -> Unit,
    onOpenRecent: () -> Unit,
    onDismissLive: () -> Unit,
    onDismissRecent: () -> Unit,
) {
    val context = LocalContext.current
    val steerable = state.rows.head.capabilities.steering == true && state.rows.running && !header.watchOnly
    if (menuOpen) {
        val prompts = session.recentPrompts()
        val showRecent = !header.watchOnly && prompts.isNotEmpty() && navigation.onPickRecentPrompt != null
        ChatMenuSheet(
            agentName = header.handle ?: header.provider,
            hostName = header.hostName,
            onDismiss = onDismissMenu,
            onFind = if (state.attached == ChatAttached.Live) onOpenFind else null,
            onRecent = if (showRecent) onOpenRecent else null,
            onAway = if (!header.watchOnly && header.listedPresent) navigation.onOpenAway else null,
            onCopyLink = { copyToClipboard(context, session.shareLink(), label = "Chat link") },
            onStopChat = if (!header.watchOnly && state.attached == ChatAttached.Live) session::stopChat else null,
            onStopped = navigation.onBack,
        )
    }
    if (liveSheetOpen) {
        LiveSheetDialog(
            work = liveWork,
            provider = header.provider,
            steerable = steerable,
            canAct = !header.watchOnly,
            stoppingTasks = state.stoppingTasks,
            onDismiss = onDismissLive,
            onDropHandoff = session::dropHandoff,
            onStopTask = session::stopTask,
            onSendGuest = session::sendGuest,
            onDismissGuest = session::dismissGuest,
            onSteerQueued = session::steerQueued,
            onDropQueued = session::dropQueued,
        )
    }
    if (recentSheetOpen && navigation.onPickRecentPrompt != null) {
        RecentSheet(
            prompts = session.recentPrompts(),
            onDismiss = onDismissRecent,
            onPick = navigation.onPickRecentPrompt,
        )
    }
    state.viewerPicture?.let { pic ->
        ImageViewerDialog(
            picture = pic,
            onDismiss = session::closePicture,
            onSave = navigation.onSaveImage,
            onShare = navigation.onShareImage,
        )
    }
}

internal fun findSubagentCard(
    rows: ChatRows,
    sessionId: String,
): SubagentCard? =
    (sequenceOf(rows.messages) + rows.subagentRows.values.asSequence())
        .flatMap { it.asReversed().asSequence() }
        .flatMap { it.parts.asSequence() }
        .filterIsInstance<ChatPart.Subagent>()
        .firstOrNull { it.subagent.sessionId == sessionId }
        ?.subagent

@Composable
internal fun rememberChatFindController(
    session: ChatSession,
    scope: CoroutineScope,
    onRevealRow: (String) -> Unit,
): ChatFindController =
    remember(session) {
        ChatFindController(
            scope = scope,
            searchRemote = session::find,
            reachRow = session::reach,
            onShowHit = { hit -> showFindHit(session, hit, onRevealRow) },
        )
    }

private fun showFindHit(
    session: ChatSession,
    hit: FindHit,
    onRevealRow: (String) -> Unit,
) {
    val state = session.state.value
    val rows = state.rows.messages
    val row = rows.firstOrNull { it.id == hit.row }
    val tucked = row?.fold?.takeIf { fold -> fold.shown.none { row.parts.getOrNull(it.toInt())?.partId == hit.part } }
    if (tucked != null && !state.isFoldOpen(FoldKeys.work(tucked.id), false)) {
        session.setFold(FoldKeys.work(tucked.id), true)
    }
    val stretch = tucked?.let { fold -> rows.firstOrNull { it.id == fold.id }?.fold?.stretch }
    stretch?.wakeHolding(hit.part)?.let { wake -> session.setFold(FoldKeys.wake(wake.id), true) }
    row?.team?.let { team -> session.setFold(FoldKeys.teamAll(team.id), true) }
    // A tucked part of a quiet stretch is drawn in the trace under the stretch's first row.
    onRevealRow(tucked?.id?.takeIf { stretch != null } ?: hit.row)
}

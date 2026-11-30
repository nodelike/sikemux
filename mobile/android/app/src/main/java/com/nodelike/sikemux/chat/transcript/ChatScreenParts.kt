package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.SubagentCard
import kotlinx.coroutines.CoroutineScope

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
                    drawn = state.drawn,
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

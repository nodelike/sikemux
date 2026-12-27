package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.AgentNames
import com.nodelike.sikemux.core.ChatAccounts
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.BuddyState
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
internal fun ChatHeaderBar(
    provider: String,
    chief: Boolean,
    heading: String?,
    handle: String?,
    crumbs: List<NamedAgentInfo>,
    onBack: () -> Unit,
    onOpenAgent: (String) -> Unit,
    onOpenMenu: () -> Unit,
    face: AgentFace? = null,
    turn: TurnState? = null,
    faceMotion: Boolean = false,
    browserTabCount: Int? = null,
    onOpenBrowser: () -> Unit = {},
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val headerState = buddyStateFromTurn(turn)
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 6.dp, vertical = 4.dp),
    ) {
        IconActionButton(onClick = onBack, contentDescription = "Back", tint = palette.ink) {
            BrandMark(vector = PhoneIcons.Back, size = 18.dp)
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.weight(1f),
        ) {
            crumbs.takeLast(1).forEach { crumb ->
                AgentInlinePill(
                    agentName = crumb.written,
                    onClick = { onOpenAgent(crumb.id) },
                    mark = {
                        AgentMarkIcon(
                            provider = crumb.provider,
                            chief = crumb.chief,
                            sizeDp = 12f,
                            face = crumb.face,
                        )
                    },
                )
                BrandMark(vector = PhoneIcons.Chevron, size = 9.dp, tint = palette.inkFaint)
            }
            AgentMarkIcon(
                provider = provider,
                chief = chief,
                sizeDp = 17f,
                face = face,
                state = headerState,
                moves = faceMotion,
            )
            Text(
                text = heading ?: handle ?: provider,
                style = typography.ui(16f, FontWeight.SemiBold),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            if (heading != null && handle != null) {
                Text(text = handle, style = typography.ui(12f), color = palette.tertiary, maxLines = 1)
            }
        }
        if (browserTabCount != null) {
            BrowserHeaderButton(tabCount = browserTabCount, onClick = onOpenBrowser)
        }
        IconActionButton(onClick = onOpenMenu, contentDescription = "Chat actions", tint = palette.tertiary) {
            BrandMark(vector = PhoneIcons.MoreVertical, size = 16.dp)
        }
    }
}

@Composable
private fun BrowserHeaderButton(
    tabCount: Int,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val label = if (tabCount == 0) "Browser" else "Browser, $tabCount open tabs"
    IconActionButton(onClick = onClick, contentDescription = label, tint = palette.tertiary) {
        Box {
            BrandMark(vector = PhoneIcons.Globe, size = 16.dp)
            if (tabCount > 0) {
                Box(
                    modifier =
                        Modifier
                            .align(Alignment.TopEnd)
                            .offset(x = 3.dp, y = (-2).dp)
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(palette.ground)
                            .padding(1.dp)
                            .clip(CircleShape)
                            .background(palette.live),
                )
            }
        }
    }
}

@Composable
internal fun TranscriptFooterBody(
    state: ChatSessionState,
    agent: AgentNames,
    hostName: String,
    canAct: Boolean,
    loadAccounts: suspend () -> ChatAccounts?,
    onRetryAttach: () -> Unit,
    onFailedTurn: (FailedTurnAction) -> Unit,
    onMoveAccount: (String) -> Unit,
    onHandOff: (String) -> Unit,
    crew: TranscriptCrew = TranscriptCrew.Empty,
    onOpenAgent: (String) -> Unit = {},
    detail: ChatDetail = ChatDetail.QUIET,
) {
    val rows = state.rows
    val doing = state.doing()
    val waiting = rows.head.turn?.takeIf { it.state == TurnPhase.WAITING }?.wait
    // Work that folds says all this on the line at its own head.
    val saidAbove = detail.normalized() == ChatDetail.QUIET && ChatDetailFolding.hasLiveWork(rows)
    val working = doing != null || (rows.running && state.permissions.isEmpty() && waiting == null)
    Column(modifier = Modifier.fillMaxWidth().padding(bottom = 28.dp)) {
        if (rows.head.queued.isNotEmpty()) QueuedMessagesFooter(rows.head.queued)
        if (working) {
            if (!saidAbove) ActivityStatusLine(doing = doing, sinceMs = state.turnSinceMs)
        } else if (waiting != null) {
            WaitingTurnLine(wait = waiting, crew = crew, onOpenAgent = onOpenAgent)
        }
        TroubleSection(
            rows, agent, hostName, canAct, loadAccounts,
            onRetryAttach, onFailedTurn, onMoveAccount, onHandOff,
        )
    }
}

private fun buddyStateFromTurn(turn: TurnState?): BuddyState {
    if (turn == null || turn.seen == true) return BuddyState.Idle
    return when (turn.state) {
        TurnPhase.WORKING -> BuddyState.Working
        TurnPhase.NEEDS_YOU -> BuddyState.Waiting
        TurnPhase.DONE -> BuddyState.Done
        TurnPhase.FAILED -> BuddyState.Error
        else -> BuddyState.Idle
    }
}

@Composable
internal fun ChatEmptyStatus(
    attached: ChatAttached,
    restoringCache: Boolean,
    isClosed: Boolean,
    isConnecting: Boolean,
    closedProblem: String,
    problem: String?,
    hostName: String,
    onRetryHost: () -> Unit,
    onRetryChat: () -> Unit,
    modifier: Modifier = Modifier,
    phoneOffline: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp),
        modifier = modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 24.dp),
    ) {
        when {
            attached != ChatAttached.Live && isClosed -> {
                Text(
                    text =
                        if (phoneOffline) {
                            "This phone is offline. Chats will load when you're back online."
                        } else {
                            "Can't reach $hostName. ${ChatWords.capitalised(closedProblem)}"
                        },
                    style = typography.meta,
                    color = palette.tertiary,
                    textAlign = TextAlign.Center,
                )
                ActionButton(title = "Try again", onClick = onRetryHost)
            }
            attached == ChatAttached.Missing -> {
                Text(
                    text = problem?.let(ChatWords::capitalised) ?: "This chat is no longer running on the host.",
                    style = typography.meta,
                    color = palette.tertiary,
                    textAlign = TextAlign.Center,
                )
                ActionButton(title = "Try again", onClick = onRetryChat)
            }
            attached == ChatAttached.Attaching && !restoringCache ->
                Row(
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CircularProgressIndicator(
                        color = palette.accent,
                        strokeWidth = 2.dp,
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        text =
                            when {
                                phoneOffline -> "This phone is offline…"
                                isConnecting -> "Reaching $hostName…"
                                else -> "Opening the chat…"
                            },
                        style = typography.meta,
                        color = palette.tertiary,
                    )
                }
        }
    }
}

@Composable
internal fun ChatBottomDock(
    state: ChatSessionState,
    showOffline: Boolean,
    isClosed: Boolean,
    closedProblem: String,
    hostName: String,
    provider: String,
    liveWork: LiveWork,
    findOpen: Boolean,
    findState: FindUiState,
    findController: ChatFindController,
    onRetryHost: () -> Unit,
    onDismissNotice: () -> Unit,
    onCloseFind: () -> Unit,
    onOpenLiveSheet: () -> Unit,
    permissionDockSlot: @Composable (ChatSessionState) -> Unit,
    composerSlot: @Composable (ChatSessionState, Boolean, (@Composable () -> Unit)?) -> Unit,
    phoneOffline: Boolean = false,
) {
    if (showOffline) {
        OfflineBanner(
            closed = isClosed,
            problem = closedProblem,
            hostName = hostName,
            onTryNow = onRetryHost,
            phoneOffline = phoneOffline,
        )
    }
    state.notice?.let { err -> NoticeBanner(text = err, onDismiss = onDismissNotice) }
    if (findOpen) {
        FindBar(
            state = findState,
            onQueryChange = findController::setQuery,
            onFlipCase = findController::flipCase,
            onFlipWord = findController::flipWord,
            onStepOlder = { findController.step(older = true) },
            onStepNewer = { findController.step(older = false) },
            onClose = onCloseFind,
        )
    } else {
        permissionDockSlot(state)
        val liveStrip: (@Composable () -> Unit)? =
            if (liveWork.any) {
                { LiveStripBar(work = liveWork, provider = provider, onOpen = onOpenLiveSheet) }
            } else {
                null
            }
        composerSlot(state, showOffline, liveStrip)
    }
}

@Composable
internal fun OfflineBanner(
    closed: Boolean,
    problem: String,
    hostName: String,
    onTryNow: () -> Unit,
    phoneOffline: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(12.dp)
    val offlineLabel =
        when {
            phoneOffline -> "This phone is offline. Messages will send when you're back online."
            closed -> "Can't reach $hostName. ${ChatWords.capitalised(problem)}"
            else -> "Reconnecting to $hostName…"
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 10.dp, vertical = 4.dp)
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 12.dp, vertical = 9.dp),
    ) {
        if (!closed && !phoneOffline) {
            CircularProgressIndicator(color = palette.accent, strokeWidth = 1.5.dp, modifier = Modifier.size(14.dp))
        }
        Text(
            text = offlineLabel,
            style = typography.ui(13f),
            color = palette.secondary,
            maxLines = 2,
            modifier = Modifier.weight(1f),
        )
        Text(
            text = "Try now",
            style = typography.ui(13f, FontWeight.SemiBold),
            color = palette.ink,
            modifier = Modifier.clickable(onClick = onTryNow),
        )
    }
}

@Composable
internal fun NoticeBanner(
    text: String,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(12.dp)
    Row(
        horizontalArrangement = Arrangement.spacedBy(9.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 10.dp, vertical = 4.dp)
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 12.dp, vertical = 9.dp),
    ) {
        BrandMark(vector = PhoneIcons.Warning, size = 13.dp, tint = palette.danger)
        Text(
            text = ChatWords.capitalised(text),
            style = typography.ui(13f),
            color = palette.secondary,
            modifier = Modifier.weight(1f),
        )
        BrandMark(
            vector = PhoneIcons.Close,
            size = 13.dp,
            tint = palette.inkDim,
            contentDescription = "Dismiss",
            modifier = Modifier.clickable(onClick = onDismiss).padding(4.dp),
        )
    }
}

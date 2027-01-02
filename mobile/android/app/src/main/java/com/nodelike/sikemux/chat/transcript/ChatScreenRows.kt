package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.normalized

// What the running turn is on now, or null where nothing is named.
internal fun ChatSessionState.doing(): DoingLine? =
    when {
        stoppingTurn -> DoingLine.of("Stopping")
        permissions.isEmpty() -> ChatWords.doing(rows.head.activity)
        else -> null
    }

// Since when the turn waits for the person; 0 when the permission came before the core said so.
private fun ChatSessionState.waitsSince(): Long? {
    val turn = rows.head.turn
    return when {
        stoppingTurn -> null
        turn?.state == TurnPhase.NEEDS_YOU -> turn.since
        permissions.isNotEmpty() -> 0L
        else -> null
    }
}

@Composable
internal fun rememberShownEntries(
    state: ChatSessionState,
    outbox: ChatOutboxOverlay,
    canEdit: Boolean,
    detail: ChatDetail,
    liveOpen: Boolean,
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
        detail,
        liveOpen,
        state.permissions,
        state.stoppingTurn,
        state.turnSinceMs,
    ) {
        val mergedRows =
            if (outbox.rows.isEmpty() && !outbox.sending) {
                state.rows
            } else {
                val heldIds = state.rows.messages.mapTo(HashSet(state.rows.messages.size)) { it.id }
                val extra = outbox.rows.filter { it.id !in heldIds }
                state.rows.copy(
                    head = state.rows.head.copy(running = state.rows.running || outbox.sending),
                    messages = state.rows.messages + extra,
                )
            }
        val msgs = mergedRows.messages
        ShownRows.buildEntries(
            rows = mergedRows,
            isOpen = state::isFoldOpen,
            detail = detail,
            live =
                ChatDetailFolding.liveLine(
                    rows = state.rows,
                    detail = detail,
                    doing = state.doing(),
                    sinceMs = state.turnSinceMs,
                    open = liveOpen,
                    waitsSince = state.waitsSince(),
                ),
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
internal fun buildRowContext(
    session: ChatSession,
    header: ChatScreenHeaderInfo,
    state: ChatSessionState,
    finding: Finding?,
    fileCache: HostFiles?,
    detail: ChatDetail,
): TranscriptRowContext {
    val subagentLookup: (String) -> SubagentCard? =
        remember(session, state.rows.head.runningSubagents, state.rows.subagentRows) {
            { sessionId -> findSubagentCard(session.state.value.rows, sessionId) }
        }
    val waiting = state.waitsSince() != null
    return remember(
        session,
        header.provider,
        header.isChief,
        header.watchOnly,
        header.face,
        header.crew,
        detail,
        finding,
        state.rows.subagentRows,
        subagentLookup,
        state.leftOut,
        state.watchedParts,
        state.folds,
        fileCache,
        waiting,
    ) {
        TranscriptRowContext(
            core = session.core,
            agentId = session.agentId,
            provider = header.provider,
            chief = header.isChief,
            detail = detail,
            face = header.face,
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
            waiting = waiting,
            canAct = !header.watchOnly,
            onOverruleDecision = session::overruleDecision,
            onUndoOverrule = session::undoOverrule,
            onReopenCard = session::reopenCard,
            loadDeliverableInfo = session::loadDeliverableInfo,
            shareDeliverable = session::shareDeliverable,
            stopDeliverableShare = session::stopDeliverableShare,
            onReportNotice = session::reportNotice,
        )
    }
}

@Composable
internal fun rememberRowCallbacks(
    session: ChatSession,
    navigation: ChatScreenNavigation,
    onRetryUnsent: (String) -> Unit,
    detail: ChatDetail,
    onRevealRow: (String) -> Unit,
    onToggleLive: () -> Unit,
    onOpenSubagent: (String) -> Unit,
): MessageRowCallbacks =
    remember(session, navigation, onRetryUnsent, detail) {
        val teamDefaultOpen = detail.normalized() == ChatDetail.FULL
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
            onToggleLive = onToggleLive,
            onToggleTeam = {
                val key = FoldKeys.team(it)
                session.setFold(key, !session.state.value.isFoldOpen(key, teamDefaultOpen))
                session.setFold(FoldKeys.teamAll(it), false)
            },
            onShowTeamAll = { session.setFold(FoldKeys.teamAll(it), true) },
            onToggleLeftOut = session::toggleLeftOut,
            onOpenUrl = navigation.onOpenUrl,
            onOpenAgent = navigation.onOpenAgent,
            onOpenSubagent = onOpenSubagent,
            onOpenArtifact = navigation.onOpenArtifact,
            onOpenImage = session::openPicture,
            onOpenHostImage = session::openHostPicture,
        )
    }

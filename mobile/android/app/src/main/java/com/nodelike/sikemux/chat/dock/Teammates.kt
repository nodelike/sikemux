package com.nodelike.sikemux.chat.dock

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.chat.turnMinutes
import com.nodelike.sikemux.core.AccountHold
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.FailureKind
import com.nodelike.sikemux.core.Inbox
import com.nodelike.sikemux.core.RemoteAgent
import com.nodelike.sikemux.core.TurnFailed
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.core.TurnStopped
import com.nodelike.sikemux.core.TurnWaitKind

/** An agent this chat leads that still has something going on. */
@Immutable
data class Teammate(
    val agentId: String,
    // The host its chat is on, when that is not the one this chat runs on.
    val hostId: String?,
    val name: String,
    val cli: String,
    val title: String?,
    val turn: TurnState,
    val group: AgentGroup,
    val startedAt: Long,
    val face: AgentFace?,
) {
    val needsYou: Boolean get() = group == AgentGroup.BLOCKED || turn.state == TurnPhase.NEEDS_YOU

    // Needs you, then working, then waiting, then whatever has ended.
    val rank: Int
        get() =
            when {
                needsYou -> 0
                turn.state == TurnPhase.WORKING -> 1
                turn.state == TurnPhase.WAITING -> 2
                else -> 3
            }

    /** What the row says after the name: the question it asks, why it ended, or its job. */
    fun detail(
        makerOf: (String) -> String,
        nowMs: Long,
    ): String? =
        when {
            needsYou -> turn.call?.question
            turn.state == TurnPhase.FAILED -> turn.failed?.let { failedWords(it, makerOf(cli), nowMs) }
            turn.state == TurnPhase.STOPPED -> turn.stopped?.let(::stoppedWords)
            else -> null
        } ?: title
}

fun teammatesOf(
    inbox: Inbox?,
    lead: String,
): List<Teammate> {
    if (inbox == null) return emptyList()
    val here = inbox.agents.filter { it.lead == lead }.mapNotNull(::teammate)
    val away = inbox.remoteAgents.filter { it.lead == lead && it.reachable }.mapNotNull(::teammate)
    return (here + away)
        .distinctBy { it.agentId }
        .sortedWith(compareBy<Teammate> { it.rank }.thenByDescending { it.startedAt }.thenBy { it.agentId })
}

private fun teammate(agent: AgentShown): Teammate? =
    agent.turn?.takeIf { it.goingOn && agent.snoozedUntil == null && agent.settledAt == null }?.let { turn ->
        Teammate(
            agentId = agent.agentId,
            hostId = null,
            name = agent.name?.let { "@$it" } ?: agent.title,
            cli = agent.cli,
            title = agent.title.takeIf { agent.titled == true && agent.name != null },
            turn = turn,
            group = agent.group,
            startedAt = agent.startedAt ?: 0L,
            face = agent.face,
        )
    }

private fun teammate(agent: RemoteAgent): Teammate? =
    agent.turn?.takeIf { it.goingOn && agent.snoozedUntil == null && agent.settledAt == null }?.let { turn ->
        Teammate(
            agentId = agent.agentId,
            hostId = agent.hostId,
            name = agent.name?.let { "@$it" } ?: agent.title,
            cli = agent.cli,
            title = agent.title.takeIf { agent.titled == true && agent.name != null },
            turn = turn,
            group = agent.group,
            startedAt = agent.startedAt ?: 0L,
            face = agent.face,
        )
    }

private val TurnState.goingOn: Boolean
    get() =
        when (state) {
            TurnPhase.DONE -> seen != true
            TurnPhase.STOPPED -> stopped?.by == null
            TurnPhase.UNKNOWN -> false
            else -> true
        }

/** How the turn stands, in a word and a time: `CI 4m`, `needs you 12m`, `failed`. */
internal fun briefTurn(
    turn: TurnState,
    nowMs: Long,
): String {
    val time = turnMinutes(turn, nowMs)
    return when (turn.state) {
        TurnPhase.WORKING -> "working"
        TurnPhase.WAITING ->
            when (turn.wait?.kind) {
                TurnWaitKind.LINE, TurnWaitKind.LAND -> "in line"
                else -> listOfNotNull(waitWord(turn.wait?.kind), time).joinToString(" ")
            }
        TurnPhase.NEEDS_YOU -> listOfNotNull("needs you", time).joinToString(" ")
        TurnPhase.DONE -> "done"
        TurnPhase.FAILED -> "failed"
        TurnPhase.STOPPED -> "stopped"
        TurnPhase.UNKNOWN -> ""
    }
}

private fun waitWord(kind: TurnWaitKind?): String =
    when (kind) {
        TurnWaitKind.CI -> "CI"
        TurnWaitKind.DEPLOY -> "deploy"
        TurnWaitKind.CHECK -> "checks"
        TurnWaitKind.TIMER -> "timer"
        TurnWaitKind.WATCH -> "watching"
        else -> "waiting"
    }

private fun failedWords(
    failed: TurnFailed,
    maker: String,
    nowMs: Long,
): String {
    val why =
        when (failed.why) {
            FailureKind.LIMIT -> "$maker's limit"
            FailureKind.SIGN_IN -> "signed out of $maker"
            FailureKind.PAYMENT ->
                when (failed.hold) {
                    AccountHold.VERIFICATION -> "$maker account needs verification"
                    AccountHold.LICENSE -> "$maker account has no valid license"
                    else -> "$maker plan is unpaid"
                }
            FailureKind.NETWORK -> "lost the connection to $maker"
            else -> failed.said ?: "the turn did not finish"
        }
    val resets = failed.resetsAt?.takeIf { it > nowMs }?.let { "resets in ${shortWait(it - nowMs)}" }
    return listOfNotNull(why, resets).joinToString(" · ")
}

private fun shortWait(ms: Long): String {
    val minutes = (ms + 59_999L) / 60_000L
    return if (minutes < 60L) "${minutes}m" else "${minutes / 60L}h"
}

private fun stoppedWords(stopped: TurnStopped): String? =
    stopped.left?.trim()?.trimEnd('.')?.takeIf { it.isNotEmpty() } ?: "nothing set to wake it"

package com.nodelike.sikemux.settings

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.asks.CallWords
import com.nodelike.sikemux.core.AttentionPolicy
import com.nodelike.sikemux.core.AttentionStateView
import com.nodelike.sikemux.core.DismissGraduationCallParams
import com.nodelike.sikemux.core.FlushDeckParams
import com.nodelike.sikemux.core.GraduateRuleCallParams
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.PlaybookCallParams
import com.nodelike.sikemux.core.PlaybookCalls
import com.nodelike.sikemux.core.PlaybookGraduationCandidate
import com.nodelike.sikemux.core.PlaybookSnapshot
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.isUnsupportedHostCall
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.haptics.Haptics
import uniffi.sikemux_mobile.ConnectionInterface

@Stable
internal class PlaybookSheetState(
    private val hub: Hub,
    private val core: String,
    private val project: String?,
) {
    var attention by mutableStateOf<AttentionStateView?>(null)
        private set
    var playbook by mutableStateOf<PlaybookSnapshot?>(null)
        private set
    var status by mutableStateOf<String?>(null)
        private set
    var problem by mutableStateOf<String?>(null)
        private set
    var unsupported by mutableStateOf(false)
        private set

    suspend fun refresh() {
        val connection = hub.live(core).connection ?: return
        problem = null
        runCatching { connection.call(PhoneCall.AttentionState) }
            .onSuccess { attention = it }
            .onFailure { err -> if (isUnsupportedHostCall(err)) unsupported = true else problem = problemOf(err) }
        val project = project ?: return
        runCatching { connection.call(PlaybookCalls.Read, PlaybookCallParams(project)) }
            .onSuccess { playbook = it }
            .onFailure { err -> if (!isUnsupportedHostCall(err)) problem = problemOf(err) }
    }

    suspend fun updatePolicy(
        feedback: String,
        transform: (AttentionPolicy) -> AttentionPolicy,
    ) {
        val before = attention ?: return
        val next = transform(before.snapshot.policy)
        val connection = connection() ?: return
        Haptics.select()
        attention = before.copy(snapshot = before.snapshot.copy(policy = next))
        runCatching { connection.call(PhoneCall.SetAttentionPolicy, next) }
            .onSuccess {
                attention = it
                done(feedback)
            }.onFailure { err ->
                attention = before
                failed(problemOf(err))
            }
    }

    suspend fun releaseDeck() {
        val connection = connection() ?: return
        runCatching { connection.call(PhoneCall.FlushDecisionDeck, FlushDeckParams(project, false)) }
            .onSuccess { released ->
                done("Released ${released.released} asks from deck")
                Haptics.askApprove()
                refresh()
            }.onFailure { err -> failed(problemOf(err)) }
    }

    suspend fun decide(
        candidate: PlaybookGraduationCandidate,
        approve: Boolean,
    ) {
        val project = project ?: return
        val connection = connection() ?: return
        runCatching {
            if (approve) {
                connection.call(
                    PlaybookCalls.Graduate,
                    GraduateRuleCallParams(project, candidate.id, candidate.proposedRule),
                )
            } else {
                connection.call(PlaybookCalls.DismissGraduation, DismissGraduationCallParams(project, candidate.id))
            }
        }.onSuccess { updated ->
            playbook = updated
            done(if (approve) "Graduated rule to Playbook" else "Dismissed offer")
            if (approve) Haptics.askApprove()
        }.onFailure { err -> failed(problemOf(err)) }
    }

    private fun connection(): ConnectionInterface? =
        hub.live(core).connection.also { if (it == null) failed(CallWords.NOT_CONNECTED) }

    private fun done(feedback: String) {
        status = feedback
        problem = null
    }

    private fun failed(why: String) {
        status = null
        problem = why
        Haptics.errorReject()
    }
}

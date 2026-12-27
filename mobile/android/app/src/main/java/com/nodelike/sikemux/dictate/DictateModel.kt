package com.nodelike.sikemux.dictate

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.voice.DictateRequest
import com.nodelike.sikemux.voice.DictationPhase
import com.nodelike.sikemux.voice.PendingDictationDraft
import com.nodelike.sikemux.voice.ResolvedDictationTarget
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.receiveAsFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

internal enum class DictateEffect { OpenApp, Close }

/** One quick dictation, from the first sound to the words waiting in a chat's composer. */
internal class DictateModel(
    private val deps: DictateDeps,
) : ViewModel() {
    private val plumbing = deps.plumbing
    private val voice = plumbing.voiceStore
    private val progress = MutableStateFlow(DictateProgress())
    private val effectQueue = Channel<DictateEffect>(Channel.BUFFERED)

    private var request = DictateRequest()
    private var picked = false
    private var visible = false
    private var handingOff: Job? = null
    private var lettingGo: Job? = null

    val effects: Flow<DictateEffect> = effectQueue.receiveAsFlow()

    val state: StateFlow<DictateUiState> =
        combine(progress, voice.state, deps.hub.snapshots) { now, heard, _ ->
            DictateUiState(
                step = now.step(heard),
                hidden = now.phoneLocked || now.appLocked,
                target = now.target,
                projects = plumbing.projects(),
                session = if (heard.dictation.isQuick()) heard.dictation else DictateUiState().session,
            )
        }.stateIn(viewModelScope, SharingStarted.Eagerly, DictateUiState())

    init {
        viewModelScope.launch {
            combine(deps.hub.paired, deps.hub.snapshots) { paired, _ -> paired.loaded }.collect(::settleTarget)
        }
    }

    fun shown(phoneLocked: Boolean) {
        visible = true
        lettingGo?.cancel()
        deps.holdHosts(this, true)
        progress.update { it.copy(appLocked = deps.lockStore.isLockedNow()) }
        phoneLockChanged(phoneLocked)
    }

    /** Leaving stops the microphone but keeps the words: they are written into the chat once heard. */
    fun left() {
        visible = false
        if (listening) stop()
        lettingGo =
            viewModelScope.launch {
                withTimeoutOrNull(FINISH_AWAY_MS) {
                    voice.state.first { !(it.dictation.active && it.dictation.isQuick()) }
                    handingOff?.join()
                }
                deps.holdHosts(this@DictateModel, false)
            }
    }

    fun phoneLockChanged(locked: Boolean) {
        progress.update { it.copy(phoneLocked = locked) }
        if (!locked) handOff()
    }

    fun micMissing(denied: Boolean) =
        progress.update { it.copy(mic = if (denied) MicAccess.Denied else MicAccess.Missing) }

    /** Starts listening, unless something already heard still has to reach its chat. */
    fun start(next: DictateRequest) {
        progress.update { it.copy(mic = MicAccess.Allowed) }
        if (listening || state.value.holdsWords || progress.value.heardText != null) return
        request = next
        picked = false
        val target = plumbing.startTarget(next)
        if (target != null) listen(target) else settleTarget(deps.hub.paired.value.loaded)
    }

    fun startAgain() {
        voice.clearNotice()
        progress.value.target?.let(::listen) ?: start(request)
    }

    fun stop() {
        if (listening) voice.stopDictation(sendImmediately = false)
    }

    fun pick(target: ResolvedDictationTarget) {
        val held = voice.state.value.dictation
        picked = true
        progress.update { it.copy(target = target) }
        voice.retargetDictation(target.toDictationTarget())
        if (held.hasRetryPending && held.target?.core != target.core) voice.retryPendingDictation()
    }

    fun retry() {
        if (progress.value.heardText != null) {
            progress.update { it.copy(chatProblem = null) }
            handOff()
        } else {
            voice.retryPendingDictation()
        }
    }

    fun discard() {
        handingOff?.cancel()
        dropSession()
        progress.update { it.copy(heardText = null, chatProblem = null) }
        effectQueue.trySend(DictateEffect.Close)
    }

    override fun onCleared() {
        dropSession()
        deps.holdHosts(this, false)
    }

    private val listening: Boolean
        get() = voice.state.value.dictation.let { it.isQuick() && it.phase == DictationPhase.LISTENING }

    private fun dropSession() {
        val session = voice.state.value.dictation
        if (!session.isQuick()) return
        if (session.hasRetryPending) voice.discardPendingDictation() else voice.cancelDictation()
        voice.clearNotice()
    }

    private fun listen(target: ResolvedDictationTarget) {
        progress.update { it.copy(started = true, noHost = false, target = target) }
        voice.startQuickDictation(target.toDictationTarget()) { text ->
            progress.update { it.copy(heardText = text, chatProblem = null) }
            handOff()
        }
    }

    // A cold start listens before any host has answered, so the project is named or corrected once one does.
    private fun settleTarget(hostsLoaded: Boolean) {
        val now = progress.value
        val settled = picked || now.target?.answered() == true
        if (now.mic != MicAccess.Allowed || settled) return
        val next = plumbing.startTarget(request)
        when {
            next == null && !hostsLoaded -> Unit
            next == null -> nowhereToSend()
            !now.started -> if (visible) listen(next)
            next != now.target -> {
                progress.update { it.copy(target = next, noHost = false) }
                voice.retargetDictation(next.toDictationTarget())
            }
        }
    }

    // Words already caught stay, for a host that gets a project later.
    private fun nowhereToSend() {
        val session = voice.state.value.dictation
        val caught = session.isQuick() && session.phase != DictationPhase.LISTENING
        if (caught || progress.value.heardText != null) return
        if (listening) dropSession()
        progress.update { it.copy(started = false, noHost = true, target = null) }
    }

    private fun ResolvedDictationTarget.answered(): Boolean =
        projectName.isNotBlank() && deps.hub.snapshots.value[core]?.view != null

    private fun handOff() {
        val now = progress.value
        val ready = now.heardText != null && !now.phoneLocked && now.chatProblem == null
        if (!ready || handingOff?.isActive == true) return
        handingOff =
            viewModelScope.launch {
                val target = settledTarget()
                val chief = target?.let { plumbing.ensureChiefAgentId(it) }
                val agentId = chief?.getOrNull()
                if (target == null || agentId == null) {
                    val reason = chief?.exceptionOrNull()?.let(::problemOf) ?: noTargetReason()
                    progress.update { it.copy(chatProblem = reason) }
                    return@launch
                }
                val text = progress.value.heardText ?: return@launch
                deps.handOff(PendingDictationDraft(target.core, agentId, target.projectId, text))
                progress.update { it.copy(heardText = null, started = false) }
                effectQueue.send(if (visible) DictateEffect.OpenApp else DictateEffect.Close)
            }
    }

    private fun noTargetReason(): String =
        if (deps.hub.paired.value.loaded && plumbing.startTarget(request) == null) {
            "None of your hosts has a project yet."
        } else {
            "Its host has not answered yet."
        }

    private suspend fun settledTarget(): ResolvedDictationTarget? {
        val core = progress.value.target?.core ?: return null
        withTimeoutOrNull(HOST_ANSWER_MS) { deps.hub.snapshots.first { it[core]?.view != null } } ?: return null
        settleTarget(hostsLoaded = true)
        val target = progress.value.target ?: return null
        val live = plumbing.projects().find { it.core == target.core && it.projectId == target.projectId } ?: target
        return live.takeIf { it.projectId.isNotBlank() }
    }

    private companion object {
        const val HOST_ANSWER_MS = 12_000L
        const val FINISH_AWAY_MS = 40_000L
    }
}

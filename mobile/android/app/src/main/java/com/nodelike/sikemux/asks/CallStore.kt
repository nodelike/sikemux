package com.nodelike.sikemux.asks

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.chat.composer.Attachment
import com.nodelike.sikemux.chat.composer.uploadAttachments
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.CallParams
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.SnoozeCallParams
import com.nodelike.sikemux.core.SnoozePreset
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.home.AwayNoteState
import com.nodelike.sikemux.home.AwayToastController
import com.nodelike.sikemux.home.formatClockShort
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import java.io.Closeable
import java.util.Collections

@Immutable
data class CallDraft(
    val chosen: List<String>? = null,
    val explicitChosen: List<String> = emptyList(),
    val typed: String = "",
    val attachments: List<Attachment> = emptyList(),
    val runsOpen: Boolean = false,
    val sending: Boolean = false,
    val problem: String? = null,
) {
    fun chosen(call: PersonCall): List<String> = chosen ?: listOfNotNull(call.pick)

    fun choose(
        option: String,
        call: PersonCall,
    ): CallDraft {
        val now = chosen(call)
        val next =
            when {
                call.multi == true -> if (option in now) now - option else now + option
                now == listOf(option) -> emptyList()
                else -> listOf(option)
            }
        return copy(chosen = next, explicitChosen = next, problem = null)
    }

    fun chooseExplicit(
        option: String,
        call: PersonCall,
    ): CallDraft {
        val next =
            when {
                call.multi == true -> if (option in explicitChosen) explicitChosen - option else explicitChosen + option
                explicitChosen == listOf(option) -> emptyList()
                else -> listOf(option)
            }
        return copy(chosen = next, explicitChosen = next, problem = null)
    }

    fun clearExplicit(): CallDraft = copy(chosen = emptyList(), explicitChosen = emptyList(), problem = null)

    fun answer(
        call: PersonCall,
        paths: List<String> = emptyList(),
    ): AnswerCallParams? {
        val words = typed.trim().takeIf { it.isNotEmpty() }
        val attached = paths.ifEmpty { null }
        val now = chosen(call)
        return when {
            now.isEmpty() -> words?.let { AnswerCallParams(id = call.id, words = it, paths = attached) }
            call.multi == true -> AnswerCallParams(id = call.id, options = now, note = words, paths = attached)
            else -> AnswerCallParams(id = call.id, option = now.first(), note = words, paths = attached)
        }
    }

    fun ready(
        call: PersonCall,
        canAnswer: Boolean,
        seen: Boolean,
    ): Boolean {
        if (sending || !canAnswer) return false
        val now = chosen(call)
        val answered = typed.isNotBlank() || now.isNotEmpty()
        return answered && seen
    }
}

@Stable
class CallStore(
    private val hub: Hub,
    private val scope: CoroutineScope,
    val answerFailures: StateFlow<Map<String, String>> = MutableStateFlow(emptyMap()),
    private val clearAnswerFailure: (core: String, callId: String) -> Unit = { _, _ -> },
    private val seenWaitsMs: List<Long> = listOf(0L, 2_000L, 5_000L, 10_000L),
    defaultDispatcher: CoroutineDispatcher = Dispatchers.Default,
) {
    private val _drafts = MutableStateFlow<Map<String, CallDraft>>(emptyMap())
    val drafts: StateFlow<Map<String, CallDraft>> = _drafts.asStateFlow()

    private val _seen = MutableStateFlow<Set<String>>(emptySet())
    val seen: StateFlow<Set<String>> = _seen.asStateFlow()
    private val seeing = Collections.synchronizedSet(HashSet<String>())
    private val snoozeTick = MutableStateFlow(0L)
    private var snoozeWakeJob: Job? = null

    val note = AwayToastController(scope)
    val deck = StoryDeckController(hub = hub, store = this, scope = scope)

    val asks: StateFlow<PendingAsks> =
        combine(hub.paired, hub.selection, hub.snapshots, snoozeTick) { paired, selection, snapshots, _ ->
            pendingAsks(snapshots, paired.devices, selection).copy(loaded = paired.loaded)
        }.flowOn(defaultDispatcher)
            .onEach { pending ->
                pruneDrafts((pending.asks + pending.snoozed).mapTo(HashSet()) { it.call.id })
                scheduleSnoozeWake(pending.nextSnoozeExpiryMs())
            }
            .stateIn(scope, SharingStarted.Eagerly, currentAsks())

    fun watchHosts(): Closeable {
        val job =
            scope.launch {
                combine(hub.paired, hub.selection) { paired, selection ->
                    hostsInScope(paired.devices, selection).map { it.core }
                }.distinctUntilChanged().collectLatest { cores ->
                    val watches = cores.map(hub::watch)
                    try {
                        awaitCancellation()
                    } finally {
                        watches.forEach(Closeable::close)
                    }
                }
            }
        return Closeable { job.cancel() }
    }

    fun canAnswer(core: String): Boolean =
        hub.device(core)?.access != DeviceAccess.WATCH && hub.snapshots.value[core]?.isOpen == true

    fun isWatchOnly(core: String): Boolean = hub.device(core)?.access == DeviceAccess.WATCH

    fun hostCall(
        core: String,
        callId: String,
    ): PersonCall? = hub.snapshots.value[core]?.view?.calls?.firstOrNull { it.id == callId }

    fun hostView(core: String): DeviceView? = hub.snapshots.value[core]?.view

    fun edit(
        callId: String,
        change: (CallDraft) -> CallDraft,
    ) = _drafts.update { drafts -> drafts + (callId to change(drafts[callId] ?: CallDraft())) }

    fun see(
        core: String,
        call: PersonCall,
    ) {
        if (call.id in _seen.value || !seeing.add(call.id)) return
        scope.launch {
            try {
                for (wait in seenWaitsMs) {
                    delay(wait)
                    val connection = hub.live(core).connection ?: continue
                    val sent = runCatching { connection.call(PhoneCall.CallSeen, CallParams(call.id)) }
                    if (sent.isSuccess) {
                        _seen.update { it + call.id }
                        return@launch
                    }
                }
            } finally {
                seeing.remove(call.id)
            }
        }
    }

    fun clearFailure(
        core: String,
        callId: String,
    ) = clearAnswerFailure(core, callId)

    fun answer(
        core: String,
        call: PersonCall,
        params: AnswerCallParams,
        attachments: List<Attachment> = emptyList(),
    ) {
        val connection = hub.live(core).connection
        if (connection == null) {
            edit(call.id) { it.copy(problem = CallWords.NOT_CONNECTED) }
            Haptics.errorReject()
            return
        }
        val files = attachments
        val attachAgentId = uploadAgentId(core, call)
        edit(call.id) { it.copy(sending = true, problem = null) }
        scope.launch {
            val uploaded =
                if (files.isEmpty()) {
                    null
                } else {
                    uploadAttachments(connection, attachAgentId, files) { updated ->
                        edit(call.id) { it.copy(attachments = updated) }
                    }
                }
            if (uploaded != null && uploaded.paths == null) {
                edit(call.id) { it.copy(sending = false, problem = uploaded.problem) }
                Haptics.errorReject()
                return@launch
            }
            val finalParams =
                uploaded?.paths?.takeIf { it.isNotEmpty() }?.let { params.copy(paths = it) } ?: params
            val overlay = hub.applyOverlay(core) { view -> view.answered(call) }
            try {
                connection.call(PhoneCall.AnswerCall, finalParams)
                overlay.settle()
                clearAnswerFailure(core, call.id)
                Haptics.askApprove()
                _drafts.update { it - call.id }
            } catch (cancelled: CancellationException) {
                overlay.rollback()
                throw cancelled
            } catch (error: Exception) {
                overlay.rollback()
                edit(call.id) { it.copy(sending = false, problem = problemOf(error)) }
                Haptics.errorReject()
            }
        }
    }

    private fun uploadAgentId(
        core: String,
        call: PersonCall,
    ): String {
        val openIds = hub.snapshots.value[core]?.view?.chats?.mapTo(HashSet()) { it.agentId }.orEmpty()
        return if (call.asker.agentId in openIds) call.asker.agentId else CallWords.desk(call)
    }

    fun snooze(
        core: String,
        call: PersonCall,
        until: Long?,
    ) {
        val connection = hub.live(core).connection
        if (connection == null) {
            Haptics.errorReject()
            return
        }
        Haptics.tabSwitch()
        val overlay = hub.applyOverlay(core) { view -> view.snoozed(call.id, until) }
        if (until != null) {
            note.show(
                AwayNoteState(
                    text = "Snoozed until ${formatClockShort(until)}",
                    onUndo = { snooze(core, call, null) },
                ),
            )
        }
        scope.launch {
            try {
                HostCalls.invoke(connection, PhoneCall.SnoozeCall, SnoozeCallParams(call.id, until))
                overlay.settle()
            } catch (cancelled: CancellationException) {
                overlay.rollback()
                throw cancelled
            } catch (error: Exception) {
                overlay.rollback()
                note.show(AwayNoteState(text = problemOf(error), failed = true))
                Haptics.errorReject()
            }
        }
    }

    suspend fun askSnoozePresets(core: String): List<SnoozePreset> {
        val connection = hub.live(core).connection ?: throw IllegalStateException(CallWords.NOT_CONNECTED)
        return HostCalls.invoke(connection, PhoneCall.AskSnoozePresets)
    }

    private fun currentAsks(): PendingAsks =
        pendingAsks(hub.snapshots.value, hub.paired.value.devices, hub.selection.value)
            .copy(loaded = hub.paired.value.loaded)

    private fun scheduleSnoozeWake(nextExpiryMs: Long?) {
        snoozeWakeJob?.cancel()
        snoozeWakeJob = null
        if (nextExpiryMs == null) return
        val waitMs = (nextExpiryMs - System.currentTimeMillis()).coerceAtLeast(0L) + 1L
        snoozeWakeJob =
            scope.launch {
                delay(waitMs)
                snoozeTick.update { it + 1L }
            }
    }

    private fun pruneDrafts(openIds: Set<String>) {
        _drafts.update {
                drafts ->
            drafts.filter {
                    (id, draft) ->
                id in openIds || draft.sending
            }.takeIf { it.size != drafts.size } ?: drafts
        }
    }
}

private fun DeviceView.answered(call: PersonCall): DeviceView =
    copy(
        calls =
            calls?.map {
                if (it.id == call.id) it.copy(state = CallState.ANSWERED, snoozedUntil = null) else it
            },
        workspace =
            workspace.copy(
                projects =
                    workspace.projects.map { project ->
                        val waiting = project.calls ?: 0L
                        if (call.waiting && project.path == call.project && waiting > 0) {
                            project.copy(calls = waiting - 1)
                        } else {
                            project
                        }
                    },
            ),
    )

private fun DeviceView.snoozed(
    id: String,
    until: Long?,
): DeviceView {
    val before = calls?.firstOrNull { it.id == id && it.state == CallState.OPEN } ?: return this
    val after = before.copy(snoozedUntil = until)
    val step =
        when {
            before.waiting == after.waiting -> 0L
            before.waiting -> -1L
            else -> 1L
        }
    return copy(
        calls = calls?.map { if (it.id == id) after else it },
        workspace =
            workspace.copy(
                projects =
                    workspace.projects.map { project ->
                        if (step != 0L && project.path == before.project) {
                            project.copy(calls = maxOf(0L, (project.calls ?: 0L) + step))
                        } else {
                            project
                        }
                    },
            ),
    )
}

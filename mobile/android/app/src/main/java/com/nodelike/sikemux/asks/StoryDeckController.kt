package com.nodelike.sikemux.asks

import androidx.compose.runtime.Stable
import com.nodelike.sikemux.chat.composer.Attachment
import com.nodelike.sikemux.chat.composer.uploadAttachments
import com.nodelike.sikemux.core.AnswerCallParams
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostOverlayHandle
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.PromptChatParams
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.home.AwayNoteState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

private data class PendingUndoCommit(
    val id: String,
    val core: String,
    val call: PersonCall,
    val params: AnswerCallParams,
    val attachments: List<Attachment>,
    val overlay: HostOverlayHandle,
    val job: Job,
)

@Stable
class StoryDeckController(
    private val hub: Hub,
    private val store: CallStore,
    private val scope: CoroutineScope,
) {
    private val _recent = MutableStateFlow<List<DeckDecisionRecord>>(emptyList())
    val recent: StateFlow<List<DeckDecisionRecord>> = _recent.asStateFlow()

    private val pendingCommits = linkedMapOf<String, PendingUndoCommit>()

    fun commitWithUndo(
        core: String,
        call: PersonCall,
        params: AnswerCallParams,
        summary: String,
        attachments: List<Attachment> = emptyList(),
    ) {
        val connection = hub.live(core).connection
        if (connection == null) {
            store.edit(call.id) { it.copy(problem = CallWords.NOT_CONNECTED) }
            Haptics.errorReject()
            return
        }
        cancelPending(call.id, rollback = true)
        val overlay = hub.applyOverlay(core) { view -> view.markAnswered(call) }
        val recordId = "${call.id}:${System.currentTimeMillis()}"
        recordDecision(
            DeckDecisionRecord(
                id = recordId,
                core = core,
                call = call,
                summary = summary,
                snoozed = false,
                undoable = true,
            ),
        )
        if (params.option == CallWords.NOT_DOING_ID) Haptics.askDeny() else Haptics.askApprove()
        store.note.show(
            AwayNoteState(
                text = summary,
                onUndo = { undoPending(call.id, recordId) },
            ),
        )
        val job =
            scope.launch {
                delay(StoryDeckRules.UNDO_WINDOW_MS)
                finalizePending(call.id, recordId)
            }
        pendingCommits[call.id] =
            PendingUndoCommit(
                id = recordId,
                core = core,
                call = call,
                params = params,
                attachments = attachments,
                overlay = overlay,
                job = job,
            )
    }

    fun undoPending(
        callId: String,
        recordId: String? = null,
    ) {
        val cancelled = cancelPending(callId, rollback = true)
        if (cancelled) {
            Haptics.tabSwitch()
            _recent.update { list ->
                list.filterNot { it.call.id == callId && (recordId == null || it.id == recordId) }
            }
        }
    }

    fun flushPending() {
        val ids = pendingCommits.keys.toList()
        ids.forEach { callId ->
            val entry = pendingCommits[callId] ?: return@forEach
            entry.job.cancel()
            scope.launch { finalizePending(callId, entry.id) }
        }
    }

    fun recordImmediateDecision(
        core: String,
        call: PersonCall,
        summary: String,
        snoozed: Boolean = false,
    ) {
        recordDecision(
            DeckDecisionRecord(
                id = "${call.id}:${System.currentTimeMillis()}",
                core = core,
                call = call,
                summary = summary,
                snoozed = snoozed,
                undoable = false,
            ),
        )
    }

    fun sendNoteWithoutApproving(
        core: String,
        call: PersonCall,
        text: String,
        attachments: List<Attachment>,
        onDone: () -> Unit,
        onError: (String) -> Unit,
    ) {
        val connection = hub.live(core).connection
        if (connection == null) {
            onError(CallWords.NOT_CONNECTED)
            Haptics.errorReject()
            return
        }
        val trimmed = text.trim()
        if (trimmed.isEmpty() && attachments.isEmpty()) return
        val targetAgent = targetAgentId(core, call)
        store.edit(call.id) { it.copy(sending = true, problem = null) }
        scope.launch {
            val uploaded =
                if (attachments.isEmpty()) {
                    null
                } else {
                    uploadAttachments(connection, targetAgent, attachments) { updated ->
                        store.edit(call.id) { it.copy(attachments = updated) }
                    }
                }
            if (uploaded != null && uploaded.paths == null) {
                val message = uploaded.problem ?: "Could not upload files."
                store.edit(call.id) { it.copy(sending = false, problem = message) }
                onError(message)
                Haptics.errorReject()
                return@launch
            }
            val title = CallWords.title(call).take(200)
            val context =
                ChatContext(
                    uri = "sikemux://call/${call.id}",
                    title = title,
                    text = "$title\nOn your call ${call.id} \"$title\", which stays open.",
                )
            try {
                connection.call(
                    PhoneCall.PromptChat,
                    PromptChatParams(
                        agentId = targetAgent,
                        text = trimmed,
                        paths = uploaded?.paths?.takeIf { it.isNotEmpty() },
                        context = listOf(context),
                    ),
                )
                store.edit(call.id) { it.copy(sending = false, typed = "", attachments = emptyList(), problem = null) }
                val handle = call.asker.name.removePrefix("@")
                store.note.show(AwayNoteState(text = "Sent to @$handle, ask stays open"))
                Haptics.sendMessage()
                onDone()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                val message = problemOf(error)
                store.edit(call.id) { it.copy(sending = false, problem = message) }
                onError(message)
                Haptics.errorReject()
            }
        }
    }

    fun selectFromArtifact(
        callId: String,
        optionId: String,
    ) {
        store.edit(callId) {
            it.copy(chosen = listOf(optionId), explicitChosen = listOf(optionId), problem = null)
        }
    }

    fun nextDeckAtMs(core: String?): Long? {
        val snapshots = hub.snapshots.value
        val views =
            if (core != null) {
                listOfNotNull(snapshots[core]?.view)
            } else {
                snapshots.values.mapNotNull { it.view }
            }
        return views.mapNotNull { it.attention?.nextDeckAt }.minOrNull()
    }

    private suspend fun finalizePending(
        callId: String,
        recordId: String,
    ) {
        val entry = pendingCommits.remove(callId) ?: return
        markNotUndoable(recordId)
        val connection = hub.live(entry.core).connection
        if (connection == null) {
            entry.overlay.rollback()
            store.edit(callId) { it.copy(sending = false, problem = CallWords.NOT_CONNECTED) }
            store.note.show(AwayNoteState(text = CallWords.NOT_CONNECTED, failed = true))
            Haptics.errorReject()
            return
        }
        val files = if (entry.call.secret == true) emptyList() else entry.attachments
        val attachAgentId = targetAgentId(entry.core, entry.call)
        val uploaded =
            if (files.isEmpty()) {
                null
            } else {
                uploadAttachments(connection, attachAgentId, files) { updated ->
                    store.edit(callId) { it.copy(attachments = updated) }
                }
            }
        if (uploaded != null && uploaded.paths == null) {
            entry.overlay.rollback()
            val message = uploaded.problem ?: "Could not upload files."
            store.edit(callId) { it.copy(sending = false, problem = message) }
            store.note.show(AwayNoteState(text = message, failed = true))
            Haptics.errorReject()
            return
        }
        val finalParams =
            uploaded?.paths?.takeIf { it.isNotEmpty() }?.let { entry.params.copy(paths = it) } ?: entry.params
        try {
            connection.call(PhoneCall.AnswerCall, finalParams)
            entry.overlay.settle()
            store.clearFailure(entry.core, callId)
            store.edit(callId) { CallDraft() }
        } catch (cancelled: CancellationException) {
            entry.overlay.rollback()
            throw cancelled
        } catch (error: Exception) {
            entry.overlay.rollback()
            val message = problemOf(error)
            store.edit(callId) { it.copy(sending = false, problem = message) }
            store.note.show(AwayNoteState(text = message, failed = true))
            Haptics.errorReject()
        }
    }

    private fun cancelPending(
        callId: String,
        rollback: Boolean,
    ): Boolean {
        val existing = pendingCommits.remove(callId) ?: return false
        existing.job.cancel()
        if (rollback) existing.overlay.rollback()
        return true
    }

    private fun recordDecision(record: DeckDecisionRecord) {
        _recent.update { current -> (listOf(record) + current).take(MAX_RECENT_DECISIONS) }
    }

    private fun markNotUndoable(recordId: String) {
        _recent.update { current ->
            current.map { if (it.id == recordId) it.copy(undoable = false) else it }
        }
    }

    private fun targetAgentId(
        core: String,
        call: PersonCall,
    ): String {
        val openIds = hub.snapshots.value[core]?.view?.chats?.mapTo(HashSet()) { it.agentId }.orEmpty()
        return if (call.asker.agentId in openIds) call.asker.agentId else CallWords.desk(call)
    }
}

private fun DeviceView.markAnswered(call: PersonCall): DeviceView =
    copy(
        calls = calls?.map { if (it.id == call.id) it.copy(state = CallState.ANSWERED) else it },
        workspace =
            workspace.copy(
                projects =
                    workspace.projects.map { project ->
                        val waiting = project.calls ?: 0L
                        if (project.path == call.project && waiting > 0) project.copy(calls = waiting - 1) else project
                    },
            ),
    )

private const val MAX_RECENT_DECISIONS = 12

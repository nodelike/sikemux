@file:Suppress("TooManyFunctions")

package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.ImageBitmap
import com.nodelike.sikemux.core.AgentParams
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.core.ChatAccounts
import com.nodelike.sikemux.core.ChatAccountsParams
import com.nodelike.sikemux.core.ChatChange
import com.nodelike.sikemux.core.ChatLeftOut
import com.nodelike.sikemux.core.ChatLeftOutParams
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.DeliverableInfoParams
import com.nodelike.sikemux.core.DeliverableSet
import com.nodelike.sikemux.core.DeliverableShareResult
import com.nodelike.sikemux.core.DropHandoffParams
import com.nodelike.sikemux.core.EditParams
import com.nodelike.sikemux.core.FindAnswer
import com.nodelike.sikemux.core.FindAt
import com.nodelike.sikemux.core.FindDirection
import com.nodelike.sikemux.core.FindParams
import com.nodelike.sikemux.core.GuestMessageParams
import com.nodelike.sikemux.core.HandOffParams
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.ImageDecoders
import com.nodelike.sikemux.core.MoveChatParams
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.PermissionAsk
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.QueuedParams
import com.nodelike.sikemux.core.ShareDeliverableParams
import com.nodelike.sikemux.core.StopDeliverableShareParams
import com.nodelike.sikemux.core.call
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.withContext
import java.net.URLEncoder
import java.util.UUID

enum class ChatAttached { Attaching, Live, Missing }

enum class FailedTurnAction { Retry, Discard, CancelResume }

@Immutable
data class ViewerPicture(
    val id: String = UUID.randomUUID().toString(),
    val name: String,
    val image: ImageBitmap? = null,
    val problem: String? = null,
)

@Immutable
data class ChatSessionState(
    val attached: ChatAttached = ChatAttached.Attaching,
    val restoringCache: Boolean = false,
    val rows: ChatRows = ChatRows.empty,
    val permissions: List<PermissionAsk> = emptyList(),
    val hasEarlier: Boolean = false,
    val earlier: EarlierState = EarlierState.Idle,
    val turnSinceMs: Long = 0L,
    val drawn: Int = 0,
    val problem: String? = null,
    val notice: String? = null,
    val stoppingTurn: Boolean = false,
    val stoppingTasks: Set<String> = emptySet(),
    val folds: Map<String, Boolean> = emptyMap(),
    val watchedParts: Set<String> = emptySet(),
    val leftOut: Map<String, Map<String, PartTree>> = emptyMap(),
    val openStripRowId: String? = null,
    val editingRowId: String? = null,
    val viewerPicture: ViewerPicture? = null,
) {
    fun isFoldOpen(
        key: String,
        defaultOpen: Boolean,
    ): Boolean = folds[key] ?: defaultOpen
}

fun ChatSession.setFold(
    key: String,
    open: Boolean,
) = updateState { it.copy(folds = it.folds + (key to open)) }

fun ChatSession.toggleFold(
    key: String,
    defaultOpen: Boolean,
) = setFold(key, !state.value.isFoldOpen(key, defaultOpen))

fun ChatSession.clearFoldOverrides() = updateState { if (it.folds.isEmpty()) it else it.copy(folds = emptyMap()) }

fun ChatSession.markWatched(
    partId: String,
    live: Boolean,
) {
    if (live && partId !in state.value.watchedParts) {
        updateState { it.copy(watchedParts = it.watchedParts + partId) }
    }
}

fun ChatSession.toggleStrip(rowId: String) {
    val owner = StripHelper.owner(state.value.rows.messages, rowId)
    updateState { it.copy(openStripRowId = if (it.openStripRowId == owner) null else owner) }
}

fun ChatSession.startEdit(rowId: String) = updateState { it.copy(openStripRowId = null, editingRowId = rowId) }

fun ChatSession.cancelEdit() = updateState { it.copy(editingRowId = null) }

fun ChatSession.openPicture(
    image: ImageBitmap,
    name: String,
) = updateState { it.copy(viewerPicture = ViewerPicture(name = name, image = image)) }

fun ChatSession.openHostPicture(path: String) {
    val name = path.substringAfterLast('/').ifEmpty { "image.png" }
    val shown = ViewerPicture(name = name)
    updateState { it.copy(viewerPicture = shown) }
    val cache = fileCache ?: return
    launchMain {
        val file = cache.read(core, path)
        val bitmap = file?.let { ImageDecoders.decodeFile(it) }
        if (state.value.viewerPicture?.id != shown.id) return@launchMain
        if (bitmap != null) {
            updateState { it.copy(viewerPicture = shown.copy(image = bitmap)) }
        } else {
            Haptics.errorReject()
            updateState { it.copy(viewerPicture = shown.copy(problem = "Could not get it from the host.")) }
        }
    }
}

fun ChatSession.closePicture() = updateState { it.copy(viewerPicture = null) }

fun ChatSession.dismissNotice() = updateState { it.copy(notice = null) }

fun ChatSession.hasRecentPrompts(): Boolean =
    state.value.rows.messages.any { msg ->
        msg.plainlySent && msg.parts.any { part -> part is ChatPart.Text && part.text.isNotBlank() }
    }

fun ChatSession.recentPrompts(): List<String> =
    state.value.rows.messages
        .filter { it.plainlySent }
        .mapNotNull { msg ->
            msg.parts.filterIsInstance<ChatPart.Text>()
                .joinToString("\n\n") { it.text }
                .trim()
                .takeIf { it.isNotEmpty() }
        }

fun ChatSession.shareLink(): String {
    val encCore = URLEncoder.encode(core, "UTF-8")
    val encAgent = URLEncoder.encode(agentId, "UTF-8")
    return "${AppConfig.urlScheme}://device/$encCore/chat/$encAgent"
}

suspend fun ChatSession.find(
    query: String,
    matchCase: Boolean,
    wholeWord: Boolean,
    from: FindAt?,
    direction: FindDirection?,
    limit: Int?,
    countOnly: Boolean,
): FindAnswer {
    val feedId = feed.mark?.feed ?: throw HostCallError.NotConnected(core)
    val conn = openConnection()
    val params =
        FindParams(
            agentId = agentId,
            feed = feedId,
            query = query,
            matchCase = matchCase,
            wholeWord = wholeWord,
            from = from,
            direction = direction,
            limit = limit?.toLong(),
            countOnly = countOnly,
        )
    return conn.call(PhoneCall.ChatFind, params)
}

fun ChatSession.cancelTurn() {
    if (state.value.stoppingTurn) return
    updateState { it.copy(stoppingTurn = true, notice = null) }
    launchMain {
        runHostAction("Could not stop the turn", undo = { updateState { it.copy(stoppingTurn = false) } }) { conn ->
            withContext(defaultDispatcher) { conn.cancel(agentId) }
        }
    }
}

suspend fun ChatSession.stopChat(): Boolean =
    runHostAction("Could not stop the chat") { conn ->
        conn.call(PhoneCall.CloseChat, AgentParams(agentId = agentId))
    }

fun ChatSession.stopTask(taskId: String) {
    if (taskId in state.value.stoppingTasks) return
    updateState { it.copy(stoppingTasks = it.stoppingTasks + taskId, notice = null) }
    launchMain {
        runHostAction("Could not stop the task") { conn ->
            withContext(defaultDispatcher) { conn.stopTask(agentId, taskId) }
        }
        updateState { it.copy(stoppingTasks = it.stoppingTasks - taskId) }
    }
}

fun ChatSession.editMessage(
    rowId: String,
    text: String,
) {
    val trimmed = text.trim()
    val row = feed.chat.messages.firstOrNull { it.id == rowId } ?: return
    val promptId = row.promptId ?: return
    if (trimmed.isEmpty()) return
    updateState { it.copy(editingRowId = null, notice = null) }
    feed.apply { rows -> rows.apply(listOf(ChatChange.Drop(from = rowId))) }
    publishNow()
    val params =
        EditParams(
            agentId = agentId,
            messageId = promptId,
            text = trimmed,
            paths = row.attachments.orEmpty(),
        )
    launchMain {
        runHostAction("Could not edit the message", undo = ::retry) { conn ->
            conn.call(PhoneCall.EditMessage, params)
        }
    }
}

fun ChatSession.failedTurn(action: FailedTurnAction) {
    val params = ChatAccountsParams(agentId = agentId)
    launchMain {
        runHostAction("Could not do that") { conn ->
            when (action) {
                FailedTurnAction.Retry -> conn.call(PhoneCall.RetryFailed, params)
                FailedTurnAction.Discard -> conn.call(PhoneCall.DiscardFailed, params)
                FailedTurnAction.CancelResume -> conn.call(PhoneCall.CancelResume, params)
            }
        }
    }
}

fun ChatSession.handOff(provider: String) {
    launchMain {
        runHostAction("Could not hand the chat over") { conn ->
            conn.call(PhoneCall.HandOff, HandOffParams(agentId = agentId, provider = provider))
        }
    }
}

fun ChatSession.dropHandoff() {
    launchMain {
        runHostAction("Could not leave the handoff out") { conn ->
            conn.call(PhoneCall.DropHandoff, DropHandoffParams(agentId = agentId))
        }
    }
}

fun ChatSession.moveToAccount(accountId: String) {
    launchMain {
        runHostAction("Could not move the chat") { conn ->
            conn.call(PhoneCall.MoveChatAccount, MoveChatParams(agentId = agentId, accountId = accountId))
        }
    }
}

fun ChatSession.steerQueued(ids: List<String>) {
    launchMain {
        runHostAction("Could not steer the turn") { conn ->
            conn.call(PhoneCall.SteerQueued, QueuedParams(agentId = agentId, ids = ids))
        }
    }
}

fun ChatSession.dropQueued(id: String) {
    launchMain {
        runHostAction("Could not drop the queued message") { conn ->
            conn.call(PhoneCall.DropQueued, QueuedParams(agentId = agentId, ids = listOf(id)))
        }
    }
}

fun ChatSession.sendGuest(id: String) {
    launchMain {
        runHostAction("Could not send the guest message") { conn ->
            conn.call(PhoneCall.SendGuestMessage, GuestMessageParams(agentId = agentId, id = id))
        }
    }
}

fun ChatSession.dismissGuest(id: String) {
    launchMain {
        runHostAction("Could not dismiss the guest message") { conn ->
            conn.call(PhoneCall.DismissGuestMessage, GuestMessageParams(agentId = agentId, id = id))
        }
    }
}

suspend fun ChatSession.loadAccounts(): ChatAccounts? =
    runCatching {
        openConnection().call(PhoneCall.ChatAccounts, ChatAccountsParams(agentId = agentId))
    }.getOrNull()

suspend fun ChatSession.loadDeliverableInfo(params: DeliverableInfoParams): DeliverableSet? =
    runCatching {
        openConnection().call(PhoneCall.DeliverableInfo, params)
    }.getOrNull()

suspend fun ChatSession.shareDeliverable(params: ShareDeliverableParams): DeliverableShareResult =
    openConnection().call(PhoneCall.ShareDeliverable, params)

suspend fun ChatSession.stopDeliverableShare(params: StopDeliverableShareParams) {
    openConnection().call(PhoneCall.StopDeliverableShare, params)
}

fun ChatSession.reportNotice(text: String) = updateState { it.copy(notice = text) }

fun ChatSession.toggleLeftOut(messageId: String) {
    val current = state.value.leftOut
    if (messageId in current) {
        updateState { it.copy(leftOut = it.leftOut - messageId) }
        return
    }
    val conn = currentConnection()
    if (conn == null || !conn.isOpen()) {
        updateState { it.copy(leftOut = it.leftOut + (messageId to emptyMap())) }
        return
    }
    launchMain {
        val map =
            runCatching {
                val ans = conn.call(PhoneCall.ChatLeftOut, ChatLeftOutParams(agentId = agentId, messageId = messageId))
                ans.parts.associate { it.part to it.md }
            }.getOrDefault(emptyMap())
        updateState { it.copy(leftOut = it.leftOut + (messageId to map)) }
    }
}

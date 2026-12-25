package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatChange
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.NamedAgent
import com.nodelike.sikemux.core.RowMeta
import com.nodelike.sikemux.core.SentContext
import com.nodelike.sikemux.core.SentSpan
import com.nodelike.sikemux.core.TeamFold
import com.nodelike.sikemux.core.TurnStart
import com.nodelike.sikemux.core.Unsourced
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.core.WorkFold
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonObject

internal fun applyChatChanges(
    base: ChatRows,
    changes: List<ChatChange>,
): Pair<ChatRows, Touched> {
    if (changes.isEmpty()) return base to Touched()
    val state = BatchChatState(base, indexMain = changes.size > 1)
    for (change in changes) {
        state.apply(change)
    }
    return state.finish()
}

private class BatchChatState(
    base: ChatRows,
    private val indexMain: Boolean,
) {
    private var headRows = base
    private var headDirty = false
    private var messages: ArrayList<ChatMessage>? = null
    private var mainSource: List<ChatMessage> = base.messages
    private var mainIndex: HashMap<String, Int>? = null
    private var subagents: LinkedHashMap<String, MutableList<ChatMessage>>? = null
    private var subagentSource: Map<String, List<ChatMessage>> = base.subagentRows
    private var olderBefore: Long? = base.olderBefore
    private val touchedRows = LinkedHashSet<String>()
    private var touchedAll = false
    private var touchedHead = false

    fun apply(change: ChatChange) {
        when (change) {
            is ChatChange.Head -> {
                headRows = headRows.mergeHead(change.set)
                headDirty = true
                touchedHead = true
            }
            is ChatChange.Row -> upsertRow(change.`in`, change.row)
            is ChatChange.Part -> applyPart(change)
            is ChatChange.Text -> applyText(change)
            is ChatChange.Set -> applySet(change)
            is ChatChange.Keep -> applyKeep(change)
            is ChatChange.Drop -> applyDrop(change)
            is ChatChange.View -> resetFromView(ChatRows.fromView(change.view))
            is ChatChange.Unknown -> Unit
        }
    }

    fun finish(): Pair<ChatRows, Touched> {
        val listsChanged = messages != null || subagents != null
        val metaChanged = headDirty || olderBefore != headRows.olderBefore
        val next =
            if (!listsChanged && !metaChanged) {
                headRows
            } else {
                headRows.copy(
                    messages = messages ?: mainSource,
                    subagentRows = subagents ?: subagentSource,
                    olderBefore = olderBefore,
                )
            }
        return next to Touched(rows = touchedRows, all = touchedAll, head = touchedHead)
    }

    private fun resetFromView(next: ChatRows) {
        headRows = next
        headDirty = false
        messages = null
        mainSource = next.messages
        mainIndex = null
        subagents = null
        subagentSource = next.subagentRows
        olderBefore = next.olderBefore
        touchedAll = true
        touchedHead = true
    }

    private fun ensureMain(): ArrayList<ChatMessage> =
        messages ?: ArrayList(mainSource).also { list ->
            messages = list
            if (indexMain) mainIndex = buildIndex(list)
        }

    private fun findMainIndex(id: String): Int {
        val idx = mainIndex
        if (idx != null) return idx[id] ?: -1
        val list = messages ?: mainSource
        return list.indexOfLast { it.id == id }
    }

    private fun ensureSubagent(session: String): MutableList<ChatMessage> {
        val map =
            subagents ?: LinkedHashMap<String, MutableList<ChatMessage>>(subagentSource.size + 1).also { copy ->
                for ((key, value) in subagentSource) copy[key] = ArrayList(value)
                subagents = copy
            }
        return map.getOrPut(session) { ArrayList() }
    }

    private fun upsertRow(
        session: String?,
        row: ChatMessage,
    ) {
        if (session != null) {
            val list = ensureSubagent(session)
            val at = list.indexOfLast { it.id == row.id }
            if (at >= 0) list[at] = row else list.add(row)
            touchedHead = true
            return
        }
        val list = ensureMain()
        val at = findMainIndex(row.id)
        if (at >= 0) {
            list[at] = row
        } else {
            mainIndex?.put(row.id, list.size)
            list.add(row)
        }
        touchedRows.add(row.id)
    }

    private fun applyPart(change: ChatChange.Part) {
        editRow(change.`in`, change.row) { msg ->
            val partIdx = msg.parts.indexOfFirst { it.partId == change.part.partId }
            val nextParts =
                if (partIdx >= 0) {
                    msg.parts.toMutableList().apply { this[partIdx] = change.part }
                } else {
                    msg.parts + change.part
                }
            msg.copy(parts = nextParts)
        }
    }

    private fun applyText(change: ChatChange.Text) {
        editRow(change.`in`, change.row) { msg ->
            val partIdx = msg.parts.indexOfFirst { it.partId == change.part }
            if (partIdx < 0) return@editRow null
            val updatedPart = msg.parts[partIdx].appendText(change.text, change.md)
            val nextParts = msg.parts.toMutableList().apply { this[partIdx] = updatedPart }
            msg.copy(parts = nextParts)
        }
    }

    private fun applySet(change: ChatChange.Set) {
        val patch = change.set as? JsonObject ?: return
        editRow(change.`in`, change.row) { msg -> patchChatMessage(msg, patch) }
    }

    private fun editRow(
        session: String?,
        rowId: String,
        edit: (ChatMessage) -> ChatMessage?,
    ) {
        if (session != null) {
            val list = ensureSubagent(session)
            val at = list.indexOfLast { it.id == rowId }
            if (at >= 0) {
                val updated = edit(list[at])
                if (updated != null) list[at] = updated
            }
            touchedHead = true
            return
        }
        val at = findMainIndex(rowId)
        if (at >= 0) {
            val list = ensureMain()
            val updated = edit(list[at])
            if (updated != null) list[at] = updated
        }
        touchedRows.add(rowId)
    }

    private fun applyKeep(change: ChatChange.Keep) {
        val kept = change.rows.toHashSet()
        val list = messages ?: mainSource
        val first = list.indexOfFirst { it.id in kept }
        val next = if (first >= 0) filterKeptRows(list, first, kept) else ArrayList()
        messages = next
        mainIndex = if (indexMain) buildIndex(next) else null
        touchedAll = true
    }

    private fun filterKeptRows(
        list: List<ChatMessage>,
        first: Int,
        kept: Set<String>,
    ): ArrayList<ChatMessage> {
        val result = ArrayList<ChatMessage>(list.size)
        result.addAll(list.subList(0, first))
        for (i in first until list.size) {
            val row = list[i]
            if (row.id in kept) result.add(row)
        }
        return result
    }

    private fun applyDrop(change: ChatChange.Drop) {
        val list = messages ?: mainSource
        val at = list.indexOfFirst { it.id == change.from }
        if (at >= 0) {
            val next = ArrayList(list.subList(0, at))
            messages = next
            mainIndex = if (indexMain) buildIndex(next) else null
        }
        touchedAll = true
    }

    private fun buildIndex(list: List<ChatMessage>): HashMap<String, Int> =
        HashMap<String, Int>(list.size).apply {
            for (i in list.indices) put(list[i].id, i)
        }
}

// Patches ChatMessage metadata fields directly instead of serializing and deserializing huge PartTree ASTs.
internal fun patchChatMessage(
    row: ChatMessage,
    patch: JsonObject,
): ChatMessage? {
    if (patch.isEmpty()) return row
    var current = row
    for ((key, value) in patch) {
        val updated = applyMessageField(current, key, value)
        if (updated == null) {
            return if (key in KNOWN_MESSAGE_FIELDS) null else fallbackMergeRowJson(row, patch)
        }
        current = updated
    }
    return current
}

@Suppress("CyclomaticComplexMethod")
private fun applyMessageField(
    row: ChatMessage,
    key: String,
    value: JsonElement,
): ChatMessage? =
    when (key) {
        "id" -> decodeField<String>(value)?.let { row.copy(id = it) }
        "role" -> decodeField<ChatRole>(value)?.let { row.copy(role = it) }
        "promptId" -> decodeNullable<String>(value)?.let { row.copy(promptId = it.value) }
        "parts" -> decodeField<List<ChatPart>>(value)?.let { row.copy(parts = it) }
        "attachments" -> decodeNullable<List<String>>(value)?.let { row.copy(attachments = it.value) }
        "context" -> decodeNullable<List<SentContext>>(value)?.let { row.copy(context = it.value) }
        "spans" -> decodeNullable<List<SentSpan>>(value)?.let { row.copy(spans = it.value) }
        "letters" -> decodeNullable<List<AgentLetter>>(value)?.let { row.copy(letters = it.value) }
        "sentAt" -> decodeNullable<Long>(value)?.let { row.copy(sentAt = it.value) }
        "endedAt" -> decodeNullable<Long>(value)?.let { row.copy(endedAt = it.value) }
        "opensTurn" -> decodeNullable<TurnStart>(value)?.let { row.copy(opensTurn = it.value) }
        "meta" -> decodeNullable<RowMeta>(value)?.let { row.copy(meta = it.value) }
        "fold" -> decodeNullable<WorkFold>(value)?.let { row.copy(fold = it.value) }
        "team" -> decodeNullable<TeamFold>(value)?.let { row.copy(team = it.value) }
        "chips" -> decodeNullable<List<WhyChip>>(value)?.let { row.copy(chips = it.value) }
        "named" -> decodeNullable<List<NamedAgent>>(value)?.let { row.copy(named = it.value) }
        "leftOut" -> decodeNullable<List<Unsourced>>(value)?.let { row.copy(leftOut = it.value) }
        "fromEvent" -> decodeNullable<Long>(value)?.let { row.copy(fromEvent = it.value) }
        "ask" -> decodeNullable<Long>(value)?.let { row.copy(ask = it.value) }
        else -> null
    }

private data class DecodedOpt<T>(val value: T?)

private inline fun <reified T> decodeField(value: JsonElement): T? =
    runCatching { WireJson.decodeFromJsonElement<T>(value) }.getOrNull()

private inline fun <reified T> decodeNullable(value: JsonElement): DecodedOpt<T>? =
    if (value is JsonNull) {
        DecodedOpt(null)
    } else {
        decodeField<T>(value)?.let { DecodedOpt(it) }
    }

private fun fallbackMergeRowJson(
    row: ChatMessage,
    patch: JsonObject,
): ChatMessage? {
    val base = runCatching { WireJson.encodeToJsonElement(row).jsonObject }.getOrNull() ?: return null
    val fields = LinkedHashMap(base)
    for ((key, value) in patch) {
        if (value is JsonNull) fields.remove(key) else fields[key] = value
    }
    return runCatching { WireJson.decodeFromJsonElement<ChatMessage>(JsonObject(fields)) }.getOrNull()
}

private val KNOWN_MESSAGE_FIELDS =
    setOf(
        "id",
        "role",
        "promptId",
        "parts",
        "attachments",
        "context",
        "spans",
        "letters",
        "sentAt",
        "endedAt",
        "opensTurn",
        "meta",
        "fold",
        "team",
        "chips",
        "named",
        "leftOut",
        "fromEvent",
        "ask",
    )

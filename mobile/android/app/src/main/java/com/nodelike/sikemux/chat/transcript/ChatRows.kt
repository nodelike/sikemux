package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ChatCapabilities
import com.nodelike.sikemux.core.ChatChange
import com.nodelike.sikemux.core.ChatConnection
import com.nodelike.sikemux.core.ChatHead
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.MdChange
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.Serializable
import kotlinx.serialization.Transient
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonObject

@Immutable
@Serializable
data class ChatRows(
    val headFields: Map<String, JsonElement>,
    val head: ChatHead,
    val messages: List<ChatMessage>,
    val subagentRows: Map<String, List<ChatMessage>>,
    val olderBefore: Long? = null,
) {
    val running: Boolean get() = head.running

    // Found as the rows are built, off the main thread, so no row has to look for its stretch.
    @Transient
    val stretchIds: Set<String> =
        messages.mapNotNullTo(HashSet()) { row -> row.fold?.takeIf { it.stretch != null && it.id == row.id }?.id }

    val permissionMode: PermissionMode?
        get() = head.permissionMode.takeIf { it != PermissionMode.UNKNOWN }

    fun mergeHead(set: JsonElement): ChatRows {
        val changed = set as? JsonObject ?: return this
        val candidate = LinkedHashMap(headFields)
        for ((key, value) in changed) {
            applyHeadField(candidate, key, value)
        }
        decodeHead(candidate)?.let { decoded ->
            return copy(headFields = candidate, head = decoded)
        }
        var keptFields = LinkedHashMap(headFields)
        var keptHead = head
        var updated = false
        for ((key, value) in changed) {
            val step = LinkedHashMap(keptFields)
            applyHeadField(step, key, value)
            val decoded = decodeHead(step)
            if (decoded != null) {
                keptFields = step
                keptHead = decoded
                updated = true
            }
        }
        return if (updated) copy(headFields = keptFields, head = keptHead) else this
    }

    private fun applyHeadField(
        fields: MutableMap<String, JsonElement>,
        key: String,
        value: JsonElement,
    ) {
        if (value is JsonNull && key != "setup") {
            fields.remove(key)
        } else {
            fields[key] = value
        }
    }

    private fun decodeHead(fields: Map<String, JsonElement>): ChatHead? =
        runCatching { WireJson.decodeFromJsonElement<ChatHead>(JsonObject(fields)) }.getOrNull()

    fun withHead(edit: (ChatHead) -> ChatHead): ChatRows {
        val nextHead = edit(head)
        val encoded =
            runCatching { WireJson.encodeToJsonElement(nextHead).jsonObject }.getOrNull() ?: headFields
        return copy(headFields = encoded, head = nextHead)
    }

    fun addPage(page: ChatPage): ChatRows {
        val held = messages.mapTo(HashSet(messages.size)) { it.id }
        val prepended = page.rows.filter { it.id !in held }
        val mergedSubagents = LinkedHashMap<String, List<ChatMessage>>()
        page.subagents?.let { mergedSubagents.putAll(it) }
        mergedSubagents.putAll(subagentRows)
        return copy(
            messages = prepended + messages,
            subagentRows = mergedSubagents,
            olderBefore = page.olderBefore,
        )
    }

    fun apply(changes: List<ChatChange>): Pair<ChatRows, Touched> {
        var current = this
        val touchedRows = LinkedHashSet<String>()
        var all = false
        var headChanged = false
        for (change in changes) {
            val result = current.applyOne(change)
            current = result.rows
            touchedRows.addAll(result.touched.rows)
            all = all || result.touched.all
            headChanged = headChanged || result.touched.head
        }
        return current to Touched(rows = touchedRows, all = all, head = headChanged)
    }

    private fun applyOne(change: ChatChange): ApplyResult =
        when (change) {
            is ChatChange.Head -> ApplyResult(mergeHead(change.set), Touched(head = true))
            is ChatChange.Row ->
                within(change.`in`, change.row.id) { rows ->
                    val at = rows.indexOfLast { it.id == change.row.id }
                    if (at >= 0) rows.toMutableList().apply { this[at] = change.row } else rows + change.row
                }
            is ChatChange.Part -> applyPartChange(change)
            is ChatChange.Text -> applyTextChange(change)
            is ChatChange.Set -> applySetChange(change)
            is ChatChange.Keep -> applyKeepChange(change)
            is ChatChange.Drop -> {
                val at = messages.indexOfFirst { it.id == change.from }
                val next = if (at >= 0) messages.subList(0, at) else messages
                ApplyResult(copy(messages = next), Touched(all = true))
            }
            is ChatChange.View -> ApplyResult(fromView(change.view), Touched(all = true, head = true))
            is ChatChange.Unknown -> ApplyResult(this, Touched())
        }

    private fun applyPartChange(change: ChatChange.Part): ApplyResult =
        within(change.`in`, change.row) { rows ->
            val at = rows.indexOfLast { it.id == change.row }
            if (at < 0) return@within rows
            val msg = rows[at]
            val partIdx = msg.parts.indexOfFirst { it.partId == change.part.partId }
            val nextParts =
                if (partIdx >= 0) {
                    msg.parts.toMutableList().apply { this[partIdx] = change.part }
                } else {
                    msg.parts + change.part
                }
            rows.toMutableList().apply { this[at] = msg.copy(parts = nextParts) }
        }

    private fun applyTextChange(change: ChatChange.Text): ApplyResult =
        within(change.`in`, change.row) { rows ->
            val at = rows.indexOfLast { it.id == change.row }
            if (at < 0) return@within rows
            val msg = rows[at]
            val partIdx = msg.parts.indexOfFirst { it.partId == change.part }
            if (partIdx < 0) return@within rows
            val updatedPart = msg.parts[partIdx].appendText(change.text, change.md)
            val nextParts = msg.parts.toMutableList().apply { this[partIdx] = updatedPart }
            rows.toMutableList().apply { this[at] = msg.copy(parts = nextParts) }
        }

    private fun applySetChange(change: ChatChange.Set): ApplyResult =
        within(change.`in`, change.row) { rows ->
            val at = rows.indexOfLast { it.id == change.row }
            val patch = change.set as? JsonObject ?: return@within rows
            if (at < 0) return@within rows
            val merged = mergeRowJson(rows[at], patch) ?: return@within rows
            rows.toMutableList().apply { this[at] = merged }
        }

    private fun applyKeepChange(change: ChatChange.Keep): ApplyResult {
        val kept = change.rows.toHashSet()
        val first = messages.indexOfFirst { it.id in kept }
        val next =
            if (first >= 0) {
                messages.subList(0, first) + messages.subList(first, messages.size).filter { it.id in kept }
            } else {
                emptyList()
            }
        return ApplyResult(copy(messages = next), Touched(all = true))
    }

    private fun within(
        session: String?,
        rowId: String,
        edit: (List<ChatMessage>) -> List<ChatMessage>,
    ): ApplyResult =
        if (session != null) {
            val current = subagentRows[session].orEmpty()
            val updated = edit(current)
            val nextMap = LinkedHashMap(subagentRows).apply { put(session, updated) }
            ApplyResult(copy(subagentRows = nextMap), Touched(head = true))
        } else {
            ApplyResult(copy(messages = edit(messages)), Touched(rows = setOf(rowId)))
        }

    private fun mergeRowJson(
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

    private data class ApplyResult(
        val rows: ChatRows,
        val touched: Touched,
    )

    companion object {
        val empty: ChatRows by lazy {
            val head =
                ChatHead(
                    connection = ChatConnection.CONNECTING,
                    running = false,
                    turned = false,
                    permissionMode = PermissionMode.UNKNOWN,
                    commands = emptyList(),
                    capabilities = ChatCapabilities(steering = false, editing = false),
                    setup = JsonObject(emptyMap()),
                    permissions = emptyList(),
                    tasks = emptyList(),
                    runningSubagents = emptyList(),
                    queued = emptyList(),
                    triggers = emptyList(),
                    earlierLost = false,
                )
            val fields = WireJson.encodeToJsonElement(head).jsonObject
            ChatRows(
                headFields = fields,
                head = head,
                messages = emptyList(),
                subagentRows = emptyMap(),
                olderBefore = null,
            )
        }

        fun fromView(view: ChatView): ChatRows {
            val fields = LinkedHashMap(empty.headFields)
            runCatching { WireJson.encodeToJsonElement(view.head).jsonObject }.getOrNull()?.let { sent ->
                fields.putAll(sent)
            }
            return ChatRows(
                headFields = fields,
                head = view.head,
                messages = view.rows,
                subagentRows = view.subagents.orEmpty(),
                olderBefore = view.olderBefore,
            )
        }
    }
}

@Immutable
data class Touched(
    val rows: Set<String> = emptySet(),
    val all: Boolean = false,
    val head: Boolean = false,
) {
    fun merge(other: Touched): Touched =
        Touched(
            rows = rows + other.rows,
            all = all || other.all,
            head = head || other.head,
        )
}

val ChatPart.partId: String
    get() =
        when (this) {
            is ChatPart.Text -> id
            is ChatPart.Thought -> id
            is ChatPart.Content -> id
            is ChatPart.Tool -> id
            is ChatPart.Subagent -> id
            is ChatPart.Notice -> id
            is ChatPart.Tasks -> id
            is ChatPart.AgentNotice -> id
            is ChatPart.Account -> id
            is ChatPart.Rotation -> id
            is ChatPart.ContextHandoff -> id
            is ChatPart.Unknown -> tag
        }

fun ChatPart.appendText(
    delta: String,
    change: MdChange?,
): ChatPart =
    when (this) {
        is ChatPart.Text -> {
            val next = text + delta
            copy(text = next, md = MdPatch.applyChange(md, change, text, next))
        }
        is ChatPart.Thought -> {
            val next = text + delta
            copy(text = next, md = MdPatch.applyChange(md, change, text, next))
        }
        else -> this
    }

val ChatMessage.plainlySent: Boolean
    get() = role == ChatRole.USER && letters.isNullOrEmpty()

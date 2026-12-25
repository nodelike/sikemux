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
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.Serializable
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

    // Computed once lazily (and warmed off the main thread on open/resume) so head-only copies avoid scanning rows.
    val stretchIds: Set<String> by lazy(LazyThreadSafetyMode.PUBLICATION) {
        messages.mapNotNullTo(HashSet()) { row -> row.fold?.takeIf { it.stretch != null && it.id == row.id }?.id }
    }

    // Indexed once lazily (and warmed off-main) so NoticeOrSubagentPart lookup is O(1) instead of scanning all rows.
    val subagentCards: Map<String, SubagentCard> by lazy(LazyThreadSafetyMode.PUBLICATION) {
        buildMap {
            indexSubagentCards(messages, this)
            for (rows in subagentRows.values) indexSubagentCards(rows, this)
        }
    }

    private fun indexSubagentCards(
        rows: List<ChatMessage>,
        out: MutableMap<String, SubagentCard>,
    ) {
        for (i in rows.lastIndex downTo 0) {
            for (part in rows[i].parts) {
                if (part is ChatPart.Subagent) out.putIfAbsent(part.subagent.sessionId, part.subagent)
            }
        }
    }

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

    fun apply(changes: List<ChatChange>): Pair<ChatRows, Touched> = applyChatChanges(this, changes)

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

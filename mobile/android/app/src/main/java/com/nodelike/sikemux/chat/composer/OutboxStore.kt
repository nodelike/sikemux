package com.nodelike.sikemux.chat.composer

import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.DraftToken
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import java.io.File
import java.net.URLDecoder
import java.net.URLEncoder

@Serializable
data class SavedMessage(
    val messageId: String,
    val text: String,
    val files: List<Attachment>,
    val paths: List<String>,
    val context: List<ChatContext>,
    val at: Long,
    val steers: Boolean,
    val failed: Boolean = false,
    val problem: String? = null,
)

@Serializable
data class UnsavedDraft(
    val text: String,
    val attachments: List<Attachment>,
    val chips: List<ChatContext>,
    val tokens: List<DraftToken>,
    val tracked: Map<String, ChatContext>,
    val rev: Long? = null,
)

// JSON files kept by key in one folder of this phone, so what they hold outlives the app being killed.
open class KeptFiles(
    private val folder: File,
) {
    protected fun <T> read(
        key: String,
        serializer: KSerializer<T>,
    ): T? {
        val file = file(key)
        if (!file.exists()) return null
        return try {
            WireJson.decodeFromString(serializer, file.readText())
        } catch (_: Exception) {
            null
        }
    }

    protected fun <T> write(
        key: String,
        serializer: KSerializer<T>,
        value: T,
    ) {
        try {
            folder.mkdirs()
            val written = File(folder, "${encode(key)}.json.part")
            written.writeText(WireJson.encodeToString(serializer, value))
            written.renameTo(file(key))
        } catch (_: java.io.IOException) {
            return
        }
    }

    fun clear(key: String) {
        file(key).delete()
    }

    protected fun keys(): List<String> =
        folder.listFiles().orEmpty().filter { it.name.endsWith(".json") }.map {
            URLDecoder.decode(it.name.removeSuffix(".json"), Charsets.UTF_8)
        }

    private fun file(key: String) = File(folder, "${encode(key)}.json")

    private fun encode(key: String) = URLEncoder.encode(key, Charsets.UTF_8)
}

// Writing not saved on the host yet, or a new chat's not started.
class DraftStore(
    folder: File,
) : KeptFiles(folder) {
    fun load(key: String): UnsavedDraft? = read(key, UnsavedDraft.serializer())

    fun save(
        key: String,
        unsaved: UnsavedDraft,
    ) = write(key, UnsavedDraft.serializer(), unsaved)
}

// Messages sent while the host could not take them, sent once it can.
class OutboxStore(
    folder: File,
) : KeptFiles(folder) {
    private val serializer = ListSerializer(SavedMessage.serializer())

    fun load(
        core: String,
        agentId: String,
    ): List<SavedMessage> = read(key(core, agentId), serializer).orEmpty()

    fun save(
        core: String,
        agentId: String,
        entries: List<SavedMessage>,
    ) {
        if (entries.isEmpty()) clear(key(core, agentId)) else write(key(core, agentId), serializer, entries)
    }

    // The chats of `core` with messages still to send.
    fun pending(core: String): List<String> =
        keys().filter { it.startsWith("$core:") }.map { it.removePrefix("$core:") }

    fun forgetHost(core: String) {
        pending(core).forEach { clear(key(core, it)) }
    }

    private fun key(
        core: String,
        agentId: String,
    ) = "$core:$agentId"
}

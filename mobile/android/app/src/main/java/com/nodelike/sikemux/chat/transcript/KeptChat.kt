package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.KeptView
import kotlinx.serialization.Serializable

@Immutable
@Serializable
data class KeptChatRecord(
    val chat: ChatRows,
    val feed: String,
    val seq: Long,
    val version: Int = SCHEMA_VERSION,
) {
    companion object {
        const val SCHEMA_VERSION = 1
    }
}

interface KeptChatStore {
    suspend fun load(): KeptChatRecord?

    fun save(record: KeptChatRecord)

    suspend fun clear()
}

class DiskKeptChat(
    private val keptView: KeptView,
    core: String,
    agentId: String,
) : KeptChatStore {
    // Prefixing with "$core:" ensures KeptView.forgetHost(core) evicts all cached chats for that host.
    private val diskKey: String = "$core:chat:$agentId"

    override suspend fun load(): KeptChatRecord? {
        val loaded = keptView.loadCached(diskKey, KeptChatRecord.serializer()) ?: return null
        return loaded.takeIf { it.version == KeptChatRecord.SCHEMA_VERSION }
    }

    override fun save(record: KeptChatRecord) {
        keptView.saveCached(
            diskKey = diskKey,
            value = record,
            serializer = KeptChatRecord.serializer(),
            maxBytes = MAX_CHAT_CACHE_BYTES,
        )
    }

    override suspend fun clear() {
        keptView.forgetSwrKey(diskKey)
    }

    companion object {
        const val MAX_CHAT_CACHE_BYTES = 2L * 1024L * 1024L
    }
}

object NoOpKeptChat : KeptChatStore {
    override suspend fun load(): KeptChatRecord? = null

    override fun save(record: KeptChatRecord) = Unit

    override suspend fun clear() = Unit
}

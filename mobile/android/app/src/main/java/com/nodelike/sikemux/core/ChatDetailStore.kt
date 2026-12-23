package com.nodelike.sikemux.core

import android.content.Context
import androidx.compose.runtime.Stable
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import uniffi.sikemux_mobile.ConnectionInterface

fun ChatDetail.normalized(): ChatDetail =
    when (this) {
        ChatDetail.QUIET, ChatDetail.COMPACT, ChatDetail.FULL -> this
        ChatDetail.UNKNOWN -> ChatDetail.QUIET
    }

fun ChatDetail.wireValue(): String =
    when (normalized()) {
        ChatDetail.QUIET -> "quiet"
        ChatDetail.COMPACT -> "compact"
        ChatDetail.FULL -> "full"
        ChatDetail.UNKNOWN -> "quiet"
    }

fun ChatDetail.label(): String =
    when (normalized()) {
        ChatDetail.QUIET -> "Quiet"
        ChatDetail.COMPACT -> "Compact"
        ChatDetail.FULL -> "Full"
        ChatDetail.UNKNOWN -> "Quiet"
    }

fun ChatDetail.caption(): String =
    when (normalized()) {
        ChatDetail.QUIET -> "Replies and cards only. Work tucks into one quiet line."
        ChatDetail.COMPACT -> "Thinking, tools, and system notes each fold to one line."
        ChatDetail.FULL -> "Show thinking, tool runs, and system messages open inline."
        ChatDetail.UNKNOWN -> "Replies and cards only. Work tucks into one quiet line."
    }

val CHAT_DETAIL_CHOICES: List<ChatDetail> = listOf(ChatDetail.QUIET, ChatDetail.COMPACT, ChatDetail.FULL)

@Stable
class ChatDetailStore(
    context: Context,
    private val hub: Hub,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val mutableDetail = MutableStateFlow(loadInitial())
    val detail: StateFlow<ChatDetail> = mutableDetail.asStateFlow()

    fun set(next: ChatDetail) {
        val clean = next.normalized()
        if (clean == mutableDetail.value) return
        applyLocal(clean)
        pushToOpenHosts(clean)
    }

    fun syncFrom(connection: ConnectionInterface) {
        scope.launch {
            val parsed =
                withContext(ioDispatcher) {
                    runCatching {
                        val raw = connection.call(method = "preferences", paramsJson = "{}")
                        val field =
                            WireJson.parseToJsonElement(raw)
                                .jsonObject["chatDetail"]
                                ?.jsonPrimitive
                                ?.contentOrNull
                                ?: return@runCatching null
                        ChatDetail.fromWire(field).normalized()
                    }.getOrNull()
                }
            if (parsed != null && parsed != mutableDetail.value) {
                applyLocal(parsed)
            }
        }
    }

    private fun applyLocal(next: ChatDetail) {
        prefs.edit().putString(KEY_DETAIL, next.wireValue()).apply()
        mutableDetail.value = next
    }

    private fun pushToOpenHosts(next: ChatDetail) {
        val params = """{"key":"chatDetail","value":"${next.wireValue()}"}"""
        val targets =
            hub.openConnections().filter { (core, conn) ->
                conn.isOpen() && hub.device(core)?.access != DeviceAccess.WATCH
            }
        targets.forEach { (_, conn) ->
            scope.launch(ioDispatcher) {
                runCatching { conn.call(method = "setPreference", paramsJson = params) }
            }
        }
    }

    private fun loadInitial(): ChatDetail {
        val raw = prefs.getString(KEY_DETAIL, null) ?: return ChatDetail.QUIET
        return ChatDetail.fromWire(raw).normalized()
    }

    private companion object {
        const val PREFS_NAME = "sikemux-chat-detail"
        const val KEY_DETAIL = "chat_detail"
    }
}

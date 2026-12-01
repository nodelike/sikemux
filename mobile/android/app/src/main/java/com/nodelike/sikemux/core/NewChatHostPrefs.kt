package com.nodelike.sikemux.core

import android.content.Context
import androidx.core.content.edit

data class NewChatHostCandidate(
    val core: String,
    val fullAccess: Boolean,
    val online: Boolean,
)

fun resolveDefaultNewChatCore(
    selectedCore: String?,
    lastUsedCore: String?,
    hosts: List<NewChatHostCandidate>,
): String? {
    val full = hosts.filter { it.fullAccess }
    if (full.isEmpty()) return null
    selectedCore?.let { selected ->
        full.firstOrNull { it.core == selected }?.let { return it.core }
    }
    lastUsedCore?.let { last ->
        full.firstOrNull { it.core == last && it.online }?.let { return it.core }
    }
    full.firstOrNull { it.online }?.let { return it.core }
    return full.first().core
}

class LastNewChatHostStore(
    context: Context,
) {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun get(): String? = prefs.getString(KEY_LAST_HOST, null)?.takeIf { it.isNotBlank() }

    fun set(core: String) {
        if (core.isBlank()) return
        prefs.edit { putString(KEY_LAST_HOST, core) }
    }

    private companion object {
        const val PREFS_NAME = "sikemux-new-chat"
        const val KEY_LAST_HOST = "last_host_core"
    }
}

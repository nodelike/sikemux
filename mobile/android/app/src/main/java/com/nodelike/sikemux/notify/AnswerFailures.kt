package com.nodelike.sikemux.notify

import android.content.Context
import android.content.SharedPreferences
import androidx.core.content.edit
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** Answers sent from a card that never reached their host, kept so the call's screen can say so. */
class AnswerFailures(
    private val prefs: SharedPreferences,
) {
    constructor(context: Context) : this(context.getSharedPreferences(FILE, Context.MODE_PRIVATE))

    private val state = MutableStateFlow(read())

    val failures: StateFlow<Map<String, String>> = state.asStateFlow()

    fun problem(
        host: String,
        call: String,
    ): String? = state.value[key(host, call)]

    fun record(
        host: String,
        call: String,
        problem: String,
    ) {
        prefs.edit { putString(key(host, call), problem) }
        state.value = read()
    }

    fun clear(
        host: String,
        call: String,
    ) {
        prefs.edit { remove(key(host, call)) }
        state.value = read()
    }

    fun clearAll() {
        prefs.edit { clear() }
        state.value = emptyMap()
    }

    private fun read(): Map<String, String> =
        prefs.all.mapNotNull { (name, value) -> (value as? String)?.let { name to it } }.toMap()

    companion object {
        private const val FILE = "sikemux-answer-failures"

        fun key(
            host: String,
            call: String,
        ) = "$host|$call"
    }
}

package com.nodelike.sikemux.notify

import android.content.Context
import androidx.compose.runtime.Stable
import androidx.core.content.edit
import com.nodelike.sikemux.core.NotifyMute
import com.nodelike.sikemux.core.NotifyPrefs
import com.nodelike.sikemux.core.NotifyWhen
import com.nodelike.sikemux.core.WireJson
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.SerializationException

/** Whether the person wants notifications: unset until they first choose. */
enum class NotifyChoice { ON, OFF, UNSET }

/** The person's notification choice and what they ask every host to notify them about. */
@Stable
class NotifyPrefsStore(context: Context) {
    private val stored = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
    private val choiceState = MutableStateFlow(readChoice())
    private val prefsState = MutableStateFlow(readPrefs())

    val choice: StateFlow<NotifyChoice> = choiceState.asStateFlow()
    val prefs: StateFlow<NotifyPrefs> = prefsState.asStateFlow()

    fun choose(next: NotifyChoice) {
        stored.edit {
            if (next == NotifyChoice.UNSET) remove(CHOICE) else putString(CHOICE, next.name)
        }
        choiceState.value = next
    }

    fun update(change: (NotifyPrefs) -> NotifyPrefs) {
        val next = change(prefsState.value)
        stored.edit { putString(PREFS, WireJson.encodeToString(NotifyPrefs.serializer(), next)) }
        prefsState.value = next
    }

    fun mute(
        agent: String,
        until: Long?,
    ) = update { prefs -> prefs.copy(muted = prefs.mutes.filter { it.agentId != agent } + NotifyMute(agent, until)) }

    fun unmute(agent: String) = update { prefs -> prefs.copy(muted = prefs.mutes.filter { it.agentId != agent }) }

    fun json(): String = WireJson.encodeToString(NotifyPrefs.serializer(), prefsState.value)

    private fun readChoice(): NotifyChoice =
        NotifyChoice.entries.firstOrNull { it.name == stored.getString(CHOICE, null) } ?: NotifyChoice.UNSET

    private fun readPrefs(): NotifyPrefs {
        val text = stored.getString(PREFS, null) ?: return DEFAULT
        return try {
            WireJson.decodeFromString(NotifyPrefs.serializer(), text)
        } catch (_: SerializationException) {
            DEFAULT
        } catch (_: IllegalArgumentException) {
            DEFAULT
        }
    }

    companion object {
        private const val FILE = "sikemux-notify-prefs"
        private const val CHOICE = "choice"
        private const val PREFS = "prefs"

        val DEFAULT =
            NotifyPrefs(
                needsYou = true,
                finished = true,
                problems = true,
                `when` = NotifyWhen.AWAY,
                muted = emptyList(),
            )
    }
}

val NotifyPrefs.mutes: List<NotifyMute> get() = muted.orEmpty()

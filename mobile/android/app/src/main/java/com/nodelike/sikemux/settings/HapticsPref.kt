package com.nodelike.sikemux.settings

import android.content.Context
import androidx.compose.runtime.Stable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** Whether the person wants the app's haptics, on until they turn them off; the system's own setting still applies. */
@Stable
class HapticsPref(context: Context) {
    private val prefs = context.getSharedPreferences("sikemux-haptics", Context.MODE_PRIVATE)
    private val mutableOn = MutableStateFlow(prefs.getBoolean(ON, true))
    val on: StateFlow<Boolean> = mutableOn.asStateFlow()

    fun set(next: Boolean) {
        prefs.edit().putBoolean(ON, next).apply()
        mutableOn.value = next
    }

    private companion object {
        const val ON = "on"
    }
}

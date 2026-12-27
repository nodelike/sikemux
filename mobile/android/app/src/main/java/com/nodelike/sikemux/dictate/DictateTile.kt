package com.nodelike.sikemux.dictate

import android.app.StatusBarManager
import android.content.ComponentName
import android.content.Context
import android.graphics.drawable.Icon
import android.os.Build
import androidx.annotation.RequiresApi
import androidx.core.content.edit
import com.nodelike.sikemux.R

/** Whether the Quick Settings tile is in use, and asking Android to add it. */
internal object DictateTile {
    private const val PREFS = "sikemux.dictate"
    private const val ADDED = "tile_added"

    val canAsk: Boolean get() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU

    fun isAdded(context: Context): Boolean = prefs(context).getBoolean(ADDED, false)

    fun setAdded(
        context: Context,
        added: Boolean,
    ) = prefs(context).edit { putBoolean(ADDED, added) }

    @RequiresApi(Build.VERSION_CODES.TIRAMISU)
    fun askToAdd(
        context: Context,
        onAnswer: (added: Boolean) -> Unit,
    ) {
        val statusBar = context.getSystemService(StatusBarManager::class.java) ?: return onAnswer(false)
        statusBar.requestAddTileService(
            ComponentName(context, DictateTileService::class.java),
            context.getString(R.string.sikemux_dictate_tile),
            Icon.createWithResource(context, R.drawable.ic_dictate_mic),
            context.mainExecutor,
        ) { result ->
            val added =
                result == StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ADDED ||
                    result == StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED
            if (added) setAdded(context, true)
            onAnswer(added)
        }
    }

    private fun prefs(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}

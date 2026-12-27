package com.nodelike.sikemux.dictate

import android.annotation.SuppressLint
import android.app.ActivityOptions
import android.app.PendingIntent
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import androidx.annotation.RequiresApi
import com.nodelike.sikemux.voice.DictateRequest

/** The Quick Settings tile. It opens the sheet over the lock screen and never asks to unlock first. */
class DictateTileService : TileService() {
    override fun onTileAdded() {
        super.onTileAdded()
        DictateTile.setAdded(this, true)
    }

    override fun onTileRemoved() {
        super.onTileRemoved()
        DictateTile.setAdded(this, false)
    }

    override fun onStartListening() {
        super.onStartListening()
        val tile = qsTile ?: return
        tile.state = Tile.STATE_INACTIVE
        tile.updateTile()
    }

    override fun onClick() {
        super.onClick()
        if (isLocked) (application as DictateGraph).dictateDeps.plumbing.oemStore.recordLockedTileTap()
        val intent = dictateIntent(this, DictateRequest(source = SOURCE_TILE))
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) openPending(intent) else openDirect(intent)
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun openPending(intent: Intent) {
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val launch = PendingIntent.getActivity(this, SOURCE_TILE.hashCode(), intent, flags, launchOptions())
        startActivityAndCollapse(launch)
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    @Suppress("DEPRECATION")
    private fun launchOptions(): Bundle {
        val mode =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA) {
                ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOW_IF_VISIBLE
            } else {
                ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED
            }
        return ActivityOptions.makeBasic().setPendingIntentCreatorBackgroundActivityStartMode(mode).toBundle()
    }

    // Android 14 throws on this overload; before it, there is no other.
    @Suppress("DEPRECATION")
    @SuppressLint("StartActivityAndCollapseDeprecated")
    private fun openDirect(intent: Intent) = startActivityAndCollapse(intent)
}

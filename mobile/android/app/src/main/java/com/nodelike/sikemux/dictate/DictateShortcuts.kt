package com.nodelike.sikemux.dictate

import android.content.Context
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import com.nodelike.sikemux.R
import com.nodelike.sikemux.voice.DictateRequest
import com.nodelike.sikemux.voice.ResolvedDictationTarget

private const val SHORT_LABEL_MAX = 24

/** Home screen icons that start dictating to one project. */
internal object DictateShortcuts {
    fun supported(context: Context): Boolean = ShortcutManagerCompat.isRequestPinShortcutSupported(context)

    /** Asks the launcher to add one; the person confirms there. */
    fun pin(
        context: Context,
        project: ResolvedDictationTarget,
    ): Boolean {
        val request = DictateRequest(project.core, project.projectId, SOURCE_SHORTCUT)
        val shortcut =
            ShortcutInfoCompat.Builder(context, "dictate:${project.core}:${project.projectId}")
                .setShortLabel(project.projectName.take(SHORT_LABEL_MAX))
                .setLongLabel("Dictate to ${project.projectName}")
                .setIcon(IconCompat.createWithResource(context, R.mipmap.ic_dictate))
                .setIntent(dictateIntent(context, request))
                .build()
        return runCatching { ShortcutManagerCompat.requestPinShortcut(context, shortcut, null) }.getOrDefault(false)
    }
}
